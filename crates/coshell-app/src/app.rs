//! Application state and update logic (tabs, palette, connection prompts).

use crate::i18n::{tf, tr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coshell_ssh::config::{HostEntry, SshConfig};
use coshell_ssh::{
    ConnectOptions, Connection, ForwardSpec, HostKeyDecision, HostKeyPolicy, HostKeyQuery, HostSpec, InteractiveQuery, Progress,
    Tunnel,
};
use coshell_term::{GridSize, Session, TermEvent};
use futures::channel::oneshot;
use iced::keyboard::{self, key::Named};
use iced::{Event, Subscription, Task, event, window};
use zeroize::Zeroizing;

use crate::ai::{Ai, Attachment, Chat, Exec, ExecState, Turn};
use crate::settings::{self, CursorKind, Scheme, Settings};
use crate::assist;
use crate::conn::{self, Answers, ConnEvent, Once};
use crate::files::FilesMsg;
use crate::hosts::{Env, HostDef, HostStore, slugify};
use coshell_ai::{AiError, Format, Keychain, Role, SecretStore, StreamEvent};
use iced::widget::text_editor;
use crate::launch::Launch;

pub const PALETTE_INPUT: &str = "palette-input";
/// Tunnel statistics refresh while the panel is open.
const STATS_REFRESH: Duration = Duration::from_secs(1);
pub const CONFIRM_INPUT: &str = "hostkey-confirm";
pub const SEARCH_INPUT: &str = "term-search";
/// The `#` AI question typed at a block-view prompt.
pub const ASK_INPUT: &str = "term-ask";
/// Input for the program running in a block-view tab (no shell prompt on screen).
pub const RUN_INPUT: &str = "term-run";
pub const RENAME_INPUT: &str = "tab-rename";
pub const SIDEBAR_SEARCH_INPUT: &str = "sidebar-search";
/// Two clicks on the active tab within this time start a rename.
const TAB_DOUBLE_CLICK: Duration = Duration::from_millis(400);
const TAB_NAME_MAX_CHARS: usize = 40;
/// Notices dismiss themselves after this long.
const NOTICE_TTL: Duration = Duration::from_secs(10);
/// Terminal width kept when the AI panel is dragged wider.
const TERMINAL_MIN_W: f32 = 320.0;
/// Commands the assistant may run in a row before the user speaks again.
const AGENT_MAX_STEPS: usize = 4;
/// The assistant stops waiting for a command after this (the command itself keeps running).
const AGENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// How often the terminal is checked while a command runs.
const AGENT_POLL: std::time::Duration = std::time::Duration::from_millis(150);
/// Terminal rows searched for the command and its output.
const AGENT_WATCH_ROWS: usize = 600;
/// Remembered state (window size, zoom, panel) is written this long after it last changed.
const PERSIST_DELAY: Duration = Duration::from_secs(2);
/// How often running block commands are checked for being done.
const BLOCK_TICK: Duration = Duration::from_millis(100);
/// How often transfer progress is redrawn.
const TRANSFER_TICK: Duration = Duration::from_millis(150);
/// How often files open in a local editor are checked for saves.
const EDIT_SCAN_EVERY: Duration = Duration::from_secs(2);
/// How often the file panel looks at the terminal's folder while following it.
const FOLLOW_EVERY: Duration = Duration::from_secs(1);
/// The AI's face blinks this often, with its eyes shut for `BLINK_FOR`.
const BLINK_EVERY: Duration = Duration::from_millis(4200);
const BLINK_FOR: Duration = Duration::from_millis(140);
/// While the AI works, its eyes move to the next of `GLANCE` this often.
const GLANCE_EVERY: Duration = Duration::from_millis(450);
const GLANCE: [i8; 4] = [0, 1, 0, -1];
/// Frame interval of the chat's animated status mark (a timer: it must run on its own,
/// whether or not anything else makes the window redraw).
const FOLD_TICK: Duration = Duration::from_millis(16);
/// How long a scrollbar stays after its area last moved, how often that is checked,
/// and how long it then takes to fade away (one step per frame).
const SCROLLBAR_LINGER: Duration = Duration::from_millis(900);
const SCROLLBAR_TICK: Duration = Duration::from_millis(100);
const SCROLLBAR_FADE: Duration = Duration::from_millis(350);
const SCROLLBAR_FADE_TICK: Duration = Duration::from_millis(16);
/// The conversation's wave: how often it moves, how far each time (resting / while a reply
/// is coming), and where its phase wraps (a common multiple of the ribbons' cycles).
const WAVE_TICK: Duration = Duration::from_millis(33);
/// How long the conversation takes to pour out of the dock, and to be drawn back into it.
const CHAT_INTRO: Duration = Duration::from_millis(650);
const CHAT_OUTRO: Duration = Duration::from_millis(520);
/// Once the conversation has poured out, its glass comes up over this long.
#[cfg_attr(test, allow(dead_code))]
const GLASS_IN: Duration = Duration::from_millis(320);
/// How quickly the conversation follows a new size (window, side panel, its sides dragged):
/// the time constant of its glide (s).
const SHEET_EASE: f32 = 0.09;
/// The conversation steps aside while the assistant runs a command (so it can be watched in
/// the terminal), stays aside at least `ASIDE_HOLD` once it has, and comes back.
const ASIDE_IN: Duration = Duration::from_millis(380);
const ASIDE_HOLD: Duration = Duration::from_millis(700);
const ASIDE_OUT: Duration = Duration::from_millis(480);
const WAVE_STEP: f32 = 0.035;
const WAVE_STEP_BUSY: f32 = 0.12;
const WAVE_PERIOD: f32 = std::f32::consts::TAU * 100.0;
/// The light's clock starts over after this long (seconds): long enough that nobody sees it.
const LIGHT_PERIOD: f32 = 3600.0;
/// How long the light takes to find its voice, or lose it (seconds).
const VOICE_EASE: f32 = 0.45;
/// A longer pause between frames means the fold stopped: start it over from flat.
const FOLD_RESTART: Duration = Duration::from_millis(250);

/// How long a new shell has to show a prompt the block view recognises before the raw
/// terminal is shown instead.
const PROMPT_WAIT: Duration = Duration::from_secs(5);
/// How often a lit snippet card's edge moves.
const SNIPPET_GLOW_TICK: Duration = Duration::from_millis(33);
/// How often to look again while waiting for it (so the raw terminal comes on time).
const PROMPT_WAIT_TICK: Duration = Duration::from_millis(250);

/// How much of something lasting `length` has played since `at`: 0 → 1.
fn played(at: std::time::Instant, length: Duration) -> f32 {
    (at.elapsed().as_secs_f32() / length.as_secs_f32()).min(1.0)
}
pub fn prompt_input_id(i: usize) -> String {
    format!("prompt-{i}")
}

pub type TabId = u64;

/// Keychain service for saved server passwords (AI keys use "CoShell AI").
pub const PASSWORD_SERVICE: &str = "CoShell SSH";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    Connecting,
    Authenticating,
    Done(Duration),
}

pub enum Phase {
    Connecting,
    Live(Session),
    Failed(String),
}

pub enum Pending {
    HostKey { query: HostKeyQuery, reply: oneshot::Sender<HostKeyDecision>, confirm: String },
    Interactive {
        query: InteractiveQuery,
        reply: oneshot::Sender<Answers>,
        answers: Vec<Zeroizing<String>>,
        /// "Save this password" (login password prompts only).
        save: bool,
    },
}

pub enum TunnelState {
    Starting,
    Running(Tunnel),
    /// Stopped by the user; kept in the list so it can be started again.
    Stopped,
    Failed(String),
}

pub struct TunnelEntry {
    pub id: u64,
    pub spec: ForwardSpec,
    /// Local port was left blank: fall back to a free port if it is taken.
    pub auto_port: bool,
    pub state: TunnelState,
}

/// "Add tunnel" form, phrased by purpose rather than -L/-R/-D.
pub struct TunnelForm {
    /// 'L' server port → this PC, 'R' this PC → server, 'D' SOCKS proxy.
    pub kind: char,
    pub remote_host: String,
    pub remote_port: String,
    pub local_port: String,
    /// Also save to the host so it opens on every connect.
    pub persist: bool,
    pub error: Option<String>,
}

impl Default for TunnelForm {
    fn default() -> Self {
        Self { kind: 'L', remote_host: String::new(), remote_port: String::new(), local_port: String::new(), persist: false, error: None }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TunnelField {
    RemoteHost,
    RemotePort,
    LocalPort,
}

/// Default SOCKS port when the field is left blank.
const SOCKS_DEFAULT_PORT: u16 = 1080;
const LOOPBACK: &str = "127.0.0.1";

fn port_of(field: &str, v: &str) -> Result<u16, String> {
    v.trim().parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| tf("{0}: 1–65535 사이의 숫자를 입력하세요", &[&field]))
}

/// Turn the form into a forward. Returns (spec, auto_port).
pub fn form_spec(f: &TunnelForm) -> Result<(ForwardSpec, bool), String> {
    let blank = |v: &str| v.trim().is_empty();
    match f.kind {
        'L' => {
            let remote = port_of(tr("서버 포트"), &f.remote_port)?;
            let host = if blank(&f.remote_host) { "localhost".to_string() } else { f.remote_host.trim().to_string() };
            if host.contains(char::is_whitespace) {
                return Err(tr("서버 쪽 주소에 공백을 쓸 수 없습니다").into());
            }
            let (local, auto) = if blank(&f.local_port) { (remote, true) } else { (port_of(tr("내 PC 포트"), &f.local_port)?, false) };
            Ok((ForwardSpec::Local { bind: LOOPBACK.into(), port: local, host, host_port: remote }, auto))
        }
        'R' => {
            let local = port_of(tr("내 PC 포트"), &f.local_port)?;
            let remote = if blank(&f.remote_port) { local } else { port_of(tr("서버 포트"), &f.remote_port)? };
            Ok((ForwardSpec::Remote { bind: LOOPBACK.into(), port: remote, host: LOOPBACK.into(), host_port: local }, false))
        }
        _ => {
            let (port, auto) =
                if blank(&f.local_port) { (SOCKS_DEFAULT_PORT, true) } else { (port_of(tr("프록시 포트"), &f.local_port)?, false) };
            Ok((ForwardSpec::Dynamic { bind: LOOPBACK.into(), port }, auto))
        }
    }
}

/// `L:port:host:hostport` form stored in hosts.toml.
fn forward_string(spec: &ForwardSpec) -> String {
    match spec {
        ForwardSpec::Local { bind, port, host, host_port } => format!("L:{bind}:{port}:{host}:{host_port}"),
        ForwardSpec::Remote { bind, port, host, host_port } => format!("R:{bind}:{port}:{host}:{host_port}"),
        ForwardSpec::Dynamic { bind, port } => format!("D:{bind}:{port}"),
    }
}

pub struct Tab {
    pub id: TabId,
    pub name: String,
    pub env: Env,
    pub phase: Phase,
    /// Hop labels (`user@host[:port]`); empty for local shells.
    pub route: Vec<String>,
    pub steps: Vec<Step>,
    pub title: String,
    /// Name typed by the user; wins over the program's title.
    pub custom_name: Option<String>,
    pub exited: bool,
    pub prompt: Option<Pending>,
    pub chat: Chat,
    pub conn: Option<Connection>,
    pub tunnels: Vec<TunnelEntry>,
    /// Host alias this tab was opened from (saved tunnels go there).
    pub alias: Option<String>,
    /// Started after every successful connect (from ~/.ssh/config).
    auto_forwards: Vec<ForwardSpec>,
    /// What to reconnect to (SSH only).
    spec: Option<(Vec<HostSpec>, ConnectOptions)>,
    /// Passwords the user asked to save: written to the keychain only once
    /// the connection succeeds. (keychain account, password)
    pub(crate) save_passwords: Vec<(String, Zeroizing<String>)>,
    /// Commands seen starting here (who ran them, when, how long): shown on the blocks.
    pub metas: Vec<crate::blocks::Meta>,
    /// How this session's prompt looks, once one has been seen.
    pub sig: Option<crate::blocks::Sig>,
    /// When the shell started (or the connection came up), while it is live.
    pub live_since: Option<std::time::Instant>,
    /// Recent readings, for the resource card's graphs and gliding bars.
    pub trend: crate::metrics::Trend,
    /// The server is being watched: its readings come in by themselves (`metrics::watch`).
    /// The watch holds the connection, so it ends with the tab or when the connection is let go.
    pub watch: Option<iced::task::Handle>,
    /// When the session ended (its banner slides in from then; how long it lasted).
    pub exited_at: Option<std::time::Instant>,
    /// Live resource figures (CPU, memory, disk) and the server's OS, polled while connected.
    pub stats: Option<crate::metrics::Stats>,
    /// Remote files (SFTP), opened when the file panel is first shown for this tab.
    pub files: crate::files::Files,
    /// The git branch of the folder the prompt is in, for the prompt's segments.
    pub git: crate::branch::State,
}

impl Tab {
    pub fn is_local(&self) -> bool {
        self.spec.is_none()
    }
    pub fn display_name(&self) -> &str {
        match &self.custom_name {
            Some(n) => n,
            None if self.title.is_empty() => &self.name,
            None => &self.title,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteItem {
    Host(usize),
    Direct(String),
    NewLocal,
    NewHost,
    Servers,
    Settings,
    About,
    /// AI health check of the active session.
    AiCheck,
    /// Attach the active terminal's recent output to the AI question.
    AiAttach,
    /// Start a new AI conversation for the active session.
    NewChat,
    /// Port tunnels of the active SSH session.
    Tunnels,
    ClearTerm,
}

/// Update check started by opening "About CoShell".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AboutCheck {
    Checking,
    /// Answered: [`CoShell::update`] holds the newer release, if any.
    Done,
    Failed(String),
}

pub struct Palette {
    pub query: String,
    pub selected: usize,
}

/// Settings dialog (⌘,): an edited copy, applied on save.
pub struct SettingsDraft {
    pub tab: SettingsTab,
    /// The terminal page's tab.
    pub term_tab: TermTab,
    pub s: Settings,
    pub scrollback: String,
    pub attach_lines: String,
    pub error: Option<String>,
}

/// Pages of the settings dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    General,
    Shortcuts,
    Terminal,
    Servers,
    Keys,
    Ai,
}

/// Tabs of the settings dialog's terminal page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TermTab {
    #[default]
    Text,
    Colors,
    Scrolling,
    Compatibility,
}

/// The snippet editor: a new snippet, or the one at `index`.
#[derive(Default)]
pub struct SnippetEditor {
    pub index: Option<usize>,
    pub draft: settings::Snippet,
    pub confirm_delete: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub enum SnippetField {
    Title,
    Category,
    Cmd,
}

/// "Import key" dialog.
pub struct KeyImport {
    pub name: String,
    pub private: text_editor::Content,
    /// What the pasted / loaded text is (`None` while empty).
    pub info: Option<Result<coshell_ssh::keys::KeyInfo, String>>,
    pub passphrase: Zeroizing<String>,
    pub note: String,
    pub error: Option<String>,
}

impl Default for KeyImport {
    fn default() -> Self {
        Self {
            name: String::new(),
            private: text_editor::Content::new(),
            info: None,
            passphrase: Zeroizing::default(),
            note: String::new(),
            error: None,
        }
    }
}

fn cursor_shape(kind: CursorKind) -> coshell_term::alacritty_terminal::vte::ansi::CursorShape {
    use coshell_term::alacritty_terminal::vte::ansi::CursorShape;
    match kind {
        CursorKind::Block => CursorShape::Block,
        CursorKind::Beam => CursorShape::Beam,
        CursorKind::Underline => CursorShape::Underline,
    }
}

/// A whole number within `min..=max`.
/// `v` moved one `step` up (`dir` > 0) or down, kept within `min..=max`; what is not a number starts from `default`.
fn step_number(v: &str, dir: i8, step: usize, min: usize, max: usize, default: usize) -> String {
    let n = v.trim().parse::<usize>().unwrap_or(default);
    let n = if dir > 0 { n.saturating_add(step) } else { n.saturating_sub(step) };
    n.clamp(min, max).to_string()
}

fn number_in(label: &str, v: &str, min: usize, max: usize) -> Result<usize, String> {
    v.trim().parse::<usize>().ok().filter(|n| (min..=max).contains(n)).ok_or_else(|| tf("{0}: {1}–{2} 사이의 숫자를 입력하세요", &[&label, &min, &max]))
}

/// Scrollback search bar (⌘F) for the active tab.
#[derive(Default)]
pub struct Search {
    pub query: String,
    /// Result of the last lookup; `None` while the query is empty.
    pub found: Option<bool>,
}

pub struct CoShell {
    pub tabs: Vec<Tab>,
    pub active: Option<TabId>,
    next_id: TabId,
    pub hosts: Vec<HostEntry>,
    config: SshConfig,
    user: String,
    known_hosts: Option<PathBuf>,
    pub palette: Option<Palette>,
    pub notice: Option<String>,
    pub ai: Ai,
    /// Terminal focus requests: (generation, focused).
    pub term_focus: (u64, bool),
    pub tunnel_panel: bool,
    pub tunnel_form: TunnelForm,
    /// Keys offered in the server editor and the settings' SSH keys page.
    pub keys: Vec<crate::keys::SshKey>,
    pub key_import: Option<KeyImport>,
    pub snippet_editor: Option<SnippetEditor>,
    /// An input method is composing text (placeholders of multi-line editors step aside).
    pub composing: bool,
    /// A newer release, once found.
    pub update: Option<crate::update::Release>,
    /// The update dialog is open.
    pub update_confirm: bool,
    /// Downloading / installing.
    pub update_busy: bool,
    /// Imported key waiting for a second click on Delete.
    pub key_delete: Option<PathBuf>,
    tunnel_seq: u64,
    pub host_store: HostStore,
    hosts_path: Option<PathBuf>,
    /// Saved server passwords (OS keychain, service [`PASSWORD_SERVICE`]).
    passwords: Arc<dyn SecretStore>,
    /// Raw ~/.ssh/config text (CoShell definitions are prepended to it).
    user_config: String,
    home: PathBuf,
    pub editor: Option<HostEditor>,
    /// Server list page shown instead of the terminal.
    pub host_view: bool,
    /// "About CoShell" dialog.
    pub about: bool,
    /// Its update check (`None` while closed).
    pub about_check: Option<AboutCheck>,
    pub host_filter: String,
    /// Prod output waiting for the user's OK before it can go to the AI.
    pub attach_confirm: Option<(TabId, Attachment)>,
    pub settings: Settings,
    pub(crate) settings_path: Option<PathBuf>,
    pub settings_draft: Option<SettingsDraft>,
    /// Terminal font for `settings.font_family` (and the name it was built from).
    pub term_font: iced::Font,
    term_font_name: String,
    /// Remembered state changed since the last write.
    state_dirty: bool,
    pub search: Option<Search>,
    /// Connected SSH tab waiting for "close it?" confirmation.
    pub close_confirm: Option<TabId>,
    /// Sidebar host whose right-click menu is open.
    pub host_menu: Option<String>,
    /// Sidebar host under the pointer: shows its connect / disconnect icon.
    pub host_hover: Option<String>,
    /// Host waiting for "delete it?" confirmation (asked from its right-click menu).
    pub delete_confirm: Option<String>,
    /// Tab being renamed and the text typed so far.
    pub rename: Option<(TabId, String)>,
    last_tab_click: Option<(TabId, std::time::Instant)>,
    /// The divider being dragged (left sidebar or AI panel).
    resizing: Option<Divider>,
    /// Left sidebar: servers or snippets.
    pub sidebar_tab: SidebarTab,
    /// Collapsed server groups in the sidebar.
    pub collapsed_groups: Vec<String>,
    /// Block under the pointer in the block view.
    pub block_hover: Option<usize>,
    /// Snippet card under the pointer, and since when (its lit edge turns from then).
    pub snippet_hover: Option<(usize, std::time::Instant)>,
    /// When the side panel's list last made its entrance (a panel opened, the search changed).
    pub panel_shown: Option<std::time::Instant>,
    /// The panel and search last shown; none while the side panel is closed.
    panel_seen: Option<(SidebarTab, String)>,
    /// A server group folding open (true) or shut, and since when.
    pub group_fold: Option<(String, bool, std::time::Instant)>,
    /// Since when the pointer has been on the server row it is on (its lit edge turns from then).
    pub host_hover_since: Option<std::time::Instant>,
    /// A command flying from its snippet card into the dock.
    pub flight: Option<SnippetFlight>,
    /// Files are being dragged over the window (the file panel shows where they would go).
    pub file_drag: bool,
    /// A `#` question being typed at a block-view prompt (tab, text with its `#`). Typed
    /// here rather than in the shell so the IME composes it like any text field.
    pub ask: Option<(TabId, String)>,
    /// The question's last syllable was put back together from split pieces ([`crate::hangul`]).
    ask_joined: bool,
    /// A line typed for the running program (tab, text), sent with Enter; `#…` asks the AI.
    pub run_input: Option<(TabId, String)>,
    run_joined: bool,
    /// Production safety lock: changing commands on a production server need a second click.
    /// Destructive commands always do. Session only; starts on.
    pub prod_guard: bool,
    /// The AI face's current expression (see [`crate::ui::face`]).
    pub face: crate::ui::Face,
    /// Position in [`GLANCE`].
    glance_step: usize,
    /// Seconds into the chat's fold cycle ([`crate::ui_status`]), and when it began / last moved.
    pub fold: f32,
    fold_clock: Option<(std::time::Instant, std::time::Instant)>,
    /// When a scroll area last moved, while its scrollbar is showing.
    scrolled_at: Option<std::time::Instant>,
    /// How far along the conversation's wave is (radians): it drifts while the sheet is
    /// open and runs while a reply is coming.
    pub wave: f32,
    /// When the light's clock last moved.
    light_at: Option<std::time::Instant>,
    /// The tab whose conversation is open, and since when (its entrance plays from then).
    chat_opened: Option<(TabId, std::time::Instant)>,
    /// The tab whose conversation last closed, and since when (its exit plays from then).
    chat_closed: Option<(TabId, std::time::Instant)>,
    /// The conversation stepping aside for a command the assistant runs (true) or coming back
    /// (false), for which tab, and since when.
    aside: Option<(TabId, bool, std::time::Instant)>,
    /// The conversation's width and height as drawn, gliding toward what the window and its
    /// sides ask for, and when they last moved.
    sheet_dims: Option<(f32, f32, std::time::Instant)>,
    /// A moment of the conversation's entrance to show (tests).
    #[cfg(test)]
    pub intro_at: Option<f32>,
    /// A moment of the conversation's exit to show (tests); none: the exit is over.
    #[cfg(test)]
    pub outro_at: Option<f32>,
}

/// A command on its way from its snippet card into the dock.
pub struct SnippetFlight {
    /// Which card it left from (it lights up meanwhile).
    pub card: usize,
    pub cmd: String,
    pub from: iced::Point,
    pub to: iced::Point,
    pub at: std::time::Instant,
}

/// A draggable divider between panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Divider {
    Sidebar,
    /// A side of the AI conversation (it widens on both sides at once).
    Chat,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SidebarTab {
    #[default]
    Servers,
    Snippets,
    /// Remote files of the active SSH tab.
    Files,
}

pub struct HostEditor {
    pub original: Option<String>,
    pub def: HostDef,
    /// Settings shown read-only when the host comes from ~/.ssh/config.
    pub external: Option<HostEntry>,
    pub port: String,
    /// Auto-tunnel being put together (same form as the tunnel popover).
    pub tunnel: TunnelForm,
    /// "ssh -p 41 root@host" pasted by the user.
    /// Optional section shown under the connection fields.
    pub tab: HostTab,
    /// Jump chain being edited, first hop first; "" is a hop not picked yet.
    pub jumps: Vec<String>,
    pub error: Option<String>,
    /// New password typed by the user (empty = keep as is).
    pub password: Zeroizing<String>,
    /// Keychain account of the saved password when the editor opened.
    pub saved_password: Option<String>,
    /// "Delete saved password" pressed.
    pub forget_password: bool,
    /// Delete was pressed once; the next press deletes.
    pub confirm_delete: bool,
}

/// Optional sections of the server editor, under the always-visible connection fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HostTab {
    #[default]
    Jump,
    Tunnels,
}

impl HostEditor {
    /// Write the picked hops back as a `ProxyJump` value; unpicked slots are left out.
    fn sync_jumps(&mut self) {
        let picked: Vec<&str> = self.jumps.iter().map(String::as_str).filter(|j| !j.is_empty()).collect();
        self.def.proxy_jump = (!picked.is_empty()).then(|| picked.join(","));
    }
}

/// `ProxyJump` value → hops, first hop first.
fn split_jumps(v: Option<&str>) -> Vec<String> {
    v.unwrap_or_default().split(',').map(str::trim).filter(|j| !j.is_empty()).map(String::from).collect()
}

#[derive(Debug, Clone, Copy)]
pub enum HostField {
    Name,
    Group,
    HostName,
    User,
    Port,
    Identity,
    Password,
}

#[derive(Debug, Clone)]
pub enum Message {
    Conn(TabId, ConnEvent),
    Term(TabId, TermEvent),
    Input(TabId, Vec<u8>),
    Resize(TabId, GridSize),
    Activate(TabId),
    Close(TabId),
    CloseConfirmed(TabId),
    CloseCancel,
    Retry(TabId),
    SearchQuery(String),
    /// Next match; `true` = towards newer output.
    SearchNext(bool),
    SearchClose,
    /// The app has launched: put up the native menu bar (macOS).
    InstallMenu,
    /// Menu: copy the terminal selection.
    TermCopy,
    /// Menu: paste the clipboard into the terminal.
    TermPaste,
    TermPasted(Option<String>),
    /// ⌘+click on a web link in the terminal.
    OpenLink(String),
    TabRename(String),
    TabRenameCommit,
    TabRenameCancel,
    NoticeDismiss,
    SidebarResizeStart,
    /// A side of the AI conversation is held.
    ChatResizeStart,
    /// Cursor x while dragging a divider.
    AiResizeTo(f32),
    AiResizeEnd,
    /// Show / hide the left sidebar.
    SidebarToggle,
    /// A panel's button on the dock.
    DockTab(SidebarTab),
    /// The pointer went onto (or off) a snippet card.
    SnippetHover(Option<usize>),
    /// Where snippet card `usize` and the dock are on screen: the command flies between them.
    SnippetLaunch(usize, String, Option<iced::Rectangle>, Option<iced::Rectangle>),
    /// Next step of the conversation's wave.
    WaveTick,
    /// Show / hide the status bar.
    StatusBarToggle,
    SidebarTab(SidebarTab),
    /// Fold / unfold a server group in the sidebar.
    GroupToggle(String),
    /// A snippet: (index, run it = type + Enter; otherwise only type it).
    Snippet(usize, bool),
    SnippetNew,
    SnippetEdit(usize),
    SnippetField(SnippetField, String),
    SnippetSave,
    SnippetDeleteAsk,
    SnippetDelete,
    SnippetEditorClose,
    /// Type a command into the active terminal without running it.
    TermInsert(String),
    /// Clear the active terminal screen (Ctrl+L).
    TermClear,
    /// Save the active session (screen text + AI chat) as Markdown.
    /// Ask the AI for a quick health check of the active session.
    AiDiagnose,
    /// Turn the production safety lock on / off.
    ProdGuard,
    /// Cancel a pending "click again to run".
    AiRunCancel(TabId),
    /// Poll the active session's resource figures.
    StatsTick,
    Stats(TabId, Result<crate::metrics::Stats, String>),
    /// Check whether running block commands are back at a prompt.
    BlockTick,
    /// The AI face shuts its eyes, then opens them again.
    FaceBlink,
    FaceBlinkEnd,
    /// The working AI face looks the next way.
    FaceGlance,
    /// Next frame of the chat's folding status mark.
    FoldTick,
    /// This scroll area ([`crate::ui::scroll`]) moved: show its scrollbar for a moment.
    Scrolled(u64),
    /// Hide the scrollbar once scrolling has stopped.
    ScrollbarTick,
    /// Look whether the active tab's prompt moved to another folder or finished a command.
    BranchTick,
    /// The branch found for the folder asked about (`None`: not a repository, or not found out).
    BranchFound(TabId, crate::branch::Key, Option<String>),
    /// The pointer is over this block (its actions show).
    BlockHover(Option<usize>),
    /// Ask the AI about one block: (tab, command, output).
    BlockAsk(TabId, String, String),
    /// Give the keyboard back to the terminal (a click on the block view).
    FocusTerminal,
    /// The `#` question at the prompt was edited (empty: back to the shell).
    AskInput(String),
    /// Send the `#` question to the AI.
    AskSubmit,
    AskCancel,
    RunInput(String),
    RunSubmit,
    RunCancel,
    /// Drop the scrollback after the screen was cleared.
    ClearHistory(TabId),
    NewLocal,
    OpenPalette,
    ClosePalette,
    PaletteQuery(String),
    PaletteMove(i32),
    PaletteSubmit,
    PalettePick(PaletteItem),
    HostKeyAnswer(TabId, HostKeyDecision),
    HostKeyConfirm(TabId, String),
    PromptInput(TabId, usize, String),
    PromptSave(TabId, bool),
    PromptSubmit(TabId),
    PromptCancel(TabId),
    Shortcut(Shortcut),
    SettingsOpen,
    SettingsTab(SettingsTab),
    KeyImportOpen,
    Composing(bool),
    KeyImportClose,
    KeyImportName(String),
    KeyImportPrivate(text_editor::Action),
    KeyImportBrowse,
    /// (file name, contents) of the picked file.
    KeyImportLoaded(Option<(String, String)>),
    KeyImportPassphrase(String),
    KeyImportNote(String),
    KeyImportSave,
    KeyCopyPublic(String),
    KeyDeleteAsk(PathBuf),
    KeyDelete(PathBuf),
    SettingsClose,
    SettingsSave,
    SettingsLanguage(settings::Language),
    SettingsFontSize(i8),
    SettingsFontFamily(String),
    SettingsScheme(Scheme),
    SettingsCursor(CursorKind),
    SettingsScrollback(String),
    SettingsAttachLines(String),
    /// −1 / +1 on a number's stepper.
    SettingsScrollbackStep(i8),
    SettingsAttachLinesStep(i8),
    SettingsTermTab(TermTab),
    SettingsOptionMeta(bool),
    SettingsUpdateCheck(bool),
    UpdateCheck,
    UpdateChecked(Result<Option<crate::update::Release>, String>),
    UpdateAsk,
    UpdateCancel,
    UpdateInstall,
    UpdateInstalled(Result<PathBuf, String>),
    WindowResized(iced::Size),
    PersistState,
    /// Drag the window from an empty spot of the tab bar.
    WindowDrag,
    /// Double-click on the tab bar: zoom like a native title bar.
    WindowZoom,
    TunnelPanel,
    TunnelKind(char),
    TunnelField(TunnelField, String),
    TunnelPreset(u16),
    TunnelPersist(bool),
    TunnelAdd,
    TunnelStarted(TabId, u64, Once<Result<Tunnel, String>>),
    TunnelStop(TabId, u64),
    TunnelStart(TabId, u64),
    TunnelRemove(TabId, u64),
    TunnelCopy(String),
    TunnelOpen(u16, bool),
    Tick,
    AttachConfirm,
    AttachCancel,
    HostEdit(String),
    HostView,
    HostConnect(String),
    HostNewIn(Option<String>),
    HostTab(HostTab),
    HostGroupPick(String),
    HostFilter(String),
    HostEditorClose,
    HostField(HostField, String),
    HostEnv(Env),
    HostForwardRemove(usize),
    /// The file panel of a tab.
    Files(TabId, crate::files::FilesMsg),
    /// A file dragged onto the window.
    FileDropped(PathBuf),
    /// Files are dragged over the window (true) or away from it (false).
    FileDrag(bool),
    /// Jump chain: pick server `alias` for hop `i` (`i == len` appends).
    HostJumpPick(usize, String),
    /// Insert an empty hop after hop `i`.
    HostJumpAdd(usize),
    HostJumpRemove(usize),
    HostSave(bool),
    HostDelete,
    HostDeleteAsk,
    /// Right-click menu of a sidebar host opened (`Some`) or dismissed.
    HostMenu(Option<String>),
    /// The pointer entered (`true`) or left a sidebar host row.
    HostHover(String, bool),
    /// "Delete" picked in a host's right-click menu: asks first.
    HostMenuDelete(String),
    HostDeleteConfirmed(String),
    HostDeleteCancel,
    HostForgetPassword,
    AiToggle,
    About,
    AiProfile(String),
    AiStop(TabId),
    AiEvent(TabId, Result<StreamEvent, AiError>),
    AiAttach(TabId),
    AiDetach(TabId),
    AiNewChat(TabId),
    AiRetry(TabId),
    AiSuggest(TabId, String, bool),
    AiCopy(String),
    /// Type the command and press Enter (risky ones need a second click).
    /// ▶ on a command card: (tab, turn index, command).
    AiRun(TabId, usize, String),
    /// Switch between running read-only commands automatically and only on ▶.
    AiAutoRun,
    /// A command the assistant ran in the background finished.
    AgentDone(TabId, Result<ScreenRun, String>),
    /// Production: the user lets a command result go to the model.
    AgentSend(TabId),
    /// Show / hide a command's output in the chat (tab, turn index, run index).
    AgentToggle(TabId, usize, usize),
    AiSettingsOpen,
    AiSettingsSelect(usize),
    AiSettingsName(String),
    AiSettingsFormat(Format),
    AiSettingsBase(String),
    AiSettingsModel(String),
    AiSettingsKey(String),
    AiSettingsSaveKey,
    AiSettingsDeleteKey,
    AiSettingsFetch(bool),
    AiModels(bool, Result<Vec<String>, String>),
    AiSettingsAdd,
    AiSettingsRemove,
    AiSettingsUse,
    AiSettingsAdvanced,
    AiSettingsAdv(AdvField, String),
    AiSettingsAuth(coshell_ai::AuthStyle),
    AiSettingsHeaders(text_editor::Action),
    AiSettingsExtra(text_editor::Action),
}

/// Text fields of a profile's advanced section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvField {
    ChatPath,
    ModelsPath,
    AuthHeader,
    AnthropicVersion,
    MaxTokens,
    Temperature,
}

#[derive(Debug, Clone, Copy)]
pub enum Shortcut {
    Palette,
    NewLocal,
    CloseTab,
    Nth(usize),
    AiPanel,
    Sidebar,
    StatusBar,
    Servers,
    Settings,
    /// Tab / Shift+Tab inside a dialog; `true` = backwards.
    FocusStep(bool),
    /// Next (+1) / previous (−1) tab.
    TabStep(i32),
    /// Move the active tab right (+1) / left (−1).
    TabMove(i32),
    Find,
    /// `true` = towards newer output.
    FindNext(bool),
    /// Font size step; 0 resets.
    Zoom(i8),
    Escape,
    Up,
    Down,
}

fn app_opts(known_hosts: PathBuf) -> ConnectOptions {
    ConnectOptions { policy: HostKeyPolicy::Ask, ..ConnectOptions::new(known_hosts) }
}

impl CoShell {
    pub fn boot(launch: Launch, prefs: Settings, settings_path: Option<PathBuf>, prefs_warning: Option<String>) -> (Self, Task<Message>) {
        let home = std::env::home_dir().unwrap_or_default();
        let mut warnings: Vec<String> = prefs_warning.into_iter().collect();
        let user_config = match std::fs::read_to_string(home.join(".ssh").join("config")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                warnings.push(tf("~/.ssh/config 읽기 실패: {0}", &[&e]));
                String::new()
            }
        };
        let hosts_path = HostStore::default_path();
        let store = match hosts_path.as_deref().map(HostStore::load) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                warnings.push(tf("hosts.toml 읽기 실패: {0}", &[&e]));
                HostStore::default()
            }
            None => HostStore::default(),
        };
        let (ai, ai_warn) = Ai::load();
        warnings.extend(ai_warn);
        let mut app = Self::with_parts(
            home,
            user_config,
            store,
            hosts_path,
            ai,
            crate::login_user(),
            ConnectOptions::default_known_hosts(),
            Arc::new(Keychain(PASSWORD_SERVICE)),
        );
        app.notice = (!warnings.is_empty()).then(|| warnings.join(" · "));
        app.settings = prefs;
        app.settings_path = settings_path;
        app.apply_settings();
        let task = match launch {
            Launch::Local => app.new_local(),
            Launch::Alias(name) => app.connect_alias(&name),
            Launch::Ssh { chain, opts } => {
                let name = chain.last().map(HostSpec::label).unwrap_or_default();
                app.open_ssh(name, chain, opts, Vec::new(), Env::None)
            }
        };
        let check = if app.settings.update_check { Task::done(Message::UpdateCheck) } else { Task::none() };
        (app, Task::batch([task, Task::done(Message::InstallMenu), check]))
    }

    /// State without touching user files (also used by tests).
    #[allow(clippy::too_many_arguments)]
    pub fn with_parts(
        home: PathBuf,
        user_config: String,
        host_store: HostStore,
        hosts_path: Option<PathBuf>,
        ai: Ai,
        user: String,
        known_hosts: Option<PathBuf>,
        passwords: Arc<dyn SecretStore>,
    ) -> Self {
        let config = SshConfig::parse("", &home);
        let mut app = Self {
            tabs: Vec::new(),
            active: None,
            next_id: 1,
            hosts: Vec::new(),
            config,
            user,
            known_hosts,
            palette: None,
            notice: None,
            ai,
            term_focus: (0, true),
            tunnel_panel: false,
            tunnel_form: TunnelForm::default(),
            keys: Vec::new(),
            key_import: None,
            snippet_editor: None,
            composing: false,
            update: None,
            update_confirm: false,
            update_busy: false,
            key_delete: None,
            tunnel_seq: 0,
            host_store,
            hosts_path,
            passwords,
            user_config,
            home,
            editor: None,
            host_view: false,
            about: false,
            about_check: None,
            host_filter: String::new(),
            attach_confirm: None,
            settings: Settings::default(),
            settings_path: None,
            settings_draft: None,
            term_font: crate::fonts::MONO,
            term_font_name: String::new(),
            state_dirty: false,
            search: None,
            close_confirm: None,
            host_menu: None,
            host_hover: None,
            delete_confirm: None,
            rename: None,
            last_tab_click: None,
            resizing: None,
            sidebar_tab: SidebarTab::Servers,
            collapsed_groups: Vec::new(),
            prod_guard: true,
            face: crate::ui::Face::STILL,
            glance_step: 0,
            fold: 0.0,
            fold_clock: None,
            scrolled_at: None,
            wave: 0.0,
            light_at: None,
            chat_opened: None,
            chat_closed: None,
            aside: None,
            sheet_dims: None,
            #[cfg(test)]
            intro_at: None,
            #[cfg(test)]
            outro_at: None,
            block_hover: None,
            snippet_hover: None,
            panel_shown: None,
            panel_seen: None,
            group_fold: None,
            host_hover_since: None,
            flight: None,
            file_drag: false,
            ask: None,
            ask_joined: false,
            run_input: None,
            run_joined: false,
        };
        app.rebuild_config();
        app
    }

    /// CoShell definitions first (first match wins), then ~/.ssh/config.
    fn rebuild_config(&mut self) {
        let text = format!("{}\n{}", self.host_store.to_ssh_config(), self.user_config);
        self.config = SshConfig::parse(&text, &self.home);
        self.hosts = self.config.entries();
    }

    pub(crate) fn user_config_entry(&self, alias: &str) -> Option<HostEntry> {
        let user = SshConfig::parse(&self.user_config, &self.home);
        user.aliases().iter().any(|a| a == alias).then(|| user.entry(alias))
    }

    pub fn env_of(&self, alias: &str) -> Env {
        self.host_store.env_of(alias)
    }

    /// Display name for a host alias (CoShell name, else the alias).
    pub fn display_of(&self, alias: &str) -> String {
        self.host_store.get(alias).map_or(alias, HostDef::display).to_string()
    }

    fn connect_alias(&mut self, alias: &str) -> Task<Message> {
        self.host_view = false;
        let display = self.display_of(alias);
        self.open_target(alias, display)
    }

    /// Existing groups (store order), for suggestions.
    pub fn groups(&self) -> Vec<String> {
        let mut g: Vec<String> = Vec::new();
        for h in &self.host_store.hosts {
            if let Some(x) = &h.group
                && !g.contains(x)
            {
                g.push(x.clone());
            }
        }
        g
    }

    /// An SSH tab stuck before connecting, with a route (tests).
    /// Whether a scrollbar is showing (tests).
    #[cfg(test)]
    pub fn scrollbar_shown(&self) -> bool {
        self.scrolled_at.is_some()
    }

    /// Pretend the last scroll was `by` longer ago (tests).
    #[cfg(test)]
    pub fn rewind_scroll(&mut self, by: Duration) {
        self.scrolled_at = self.scrolled_at.and_then(|at| at.checked_sub(by));
    }

    #[cfg(test)]
    pub fn open_fake_ssh(&mut self, name: &str, route: &[&str], latencies_ms: &[u64]) -> TabId {
        let id = self.alloc_id();
        let host = HostSpec { host: name.into(), port: 22, user: "u".into(), auth: coshell_ssh::Auth::Interactive };
        self.tabs.push(Tab {
            id,
            name: name.into(),
            env: Env::Prod,
            phase: Phase::Connecting,
            route: route.iter().map(|s| s.to_string()).collect(),
            steps: latencies_ms.iter().map(|ms| Step::Done(Duration::from_millis(*ms))).collect(),
            title: String::new(),
            custom_name: None,
            exited: false,
            prompt: None,
            chat: Chat::default(),
            conn: None,
            tunnels: Vec::new(),
            alias: None,
            auto_forwards: Vec::new(),
            save_passwords: Vec::new(),
            metas: Vec::new(),
            git: Default::default(),
            sig: None,
            live_since: None,
            trend: Default::default(),
            watch: None,
            exited_at: None,
            stats: None,
            files: crate::files::Files::default(),
            spec: Some((vec![host], app_opts(PathBuf::from("/nonexistent")))),
        });
        self.active = Some(id);
        id
    }

    /// Make a tab count as a connected SSH session (tests).
    #[cfg(test)]
    pub fn mark_remote(&mut self, id: TabId) {
        let host = HostSpec { host: "h".into(), port: 22, user: "u".into(), auth: coshell_ssh::Auth::Interactive };
        if let Some(t) = self.tab_mut(id) {
            t.spec = Some((vec![host], app_opts(PathBuf::from("/nonexistent"))));
        }
    }

    /// Open a local shell tab (tests).
    #[cfg(test)]
    pub fn open_local(&mut self) -> TabId {
        let _ = self.new_local();
        self.active.expect("tab just opened")
    }

    pub fn title(&self) -> String {
        match self.active_tab() {
            Some(t) => format!("CoShell — {}", t.display_name()),
            None => "CoShell".into(),
        }
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| Some(t.id) == self.active)
    }

    fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn alloc_id(&mut self) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Terminal accepts keys only with no overlay on top.
    pub fn terminal_active(&self, tab: &Tab) -> bool {
        self.palette.is_none()
            && tab.prompt.is_none()
            && self.ai.settings.is_none()
            && !self.tunnel_panel
            && self.editor.is_none()
            && self.attach_confirm.is_none()
            && !self.host_view
            && !self.about
            && !self.update_confirm
            && self.search.is_none()
            && self.close_confirm.is_none()
            && self.settings_draft.is_none()
            && self.rename.is_none()
    }

    /// A dialog with several fields is on screen.
    pub fn form_open(&self) -> bool {
        self.editor.is_some()
            || self.settings_draft.is_some()
            || self.ai.settings.is_some()
            || self.tunnel_panel
            || self.active_tab().is_some_and(|t| t.prompt.is_some())
    }

    fn active_index(&self) -> Option<usize> {
        self.tabs.iter().position(|t| Some(t.id) == self.active)
    }

    /// Push the current settings into the font and every open session.
    fn apply_settings(&mut self) {
        // The language is process-wide; tests run in parallel and stay on the source language.
        #[cfg(not(test))]
        crate::i18n::set(crate::i18n::resolve(self.settings.language));
        if self.settings.font_family != self.term_font_name {
            self.term_font_name = self.settings.font_family.clone();
            self.term_font = if self.term_font_name.is_empty() {
                crate::fonts::MONO
            } else {
                // iced wants a 'static family name; this leaks one short string per font change.
                iced::Font::with_name(Box::leak(self.term_font_name.clone().into_boxed_str()))
            };
        }
        for tab in &self.tabs {
            if let Phase::Live(s) = &tab.phase {
                self.configure_session(s);
            }
        }
    }

    fn configure_session(&self, s: &Session) {
        s.configure(self.settings.scrollback, cursor_shape(self.settings.cursor));
    }

    /// The sidebar's snippets: the user's list, or the built-in set until it is edited.
    pub fn snippets(&self) -> Vec<settings::Snippet> {
        self.settings.snippets.clone().unwrap_or_else(crate::ui_sidebar::builtin_snippets)
    }

    fn update_snippet_editor(&mut self, m: Message) {
        let Some(ed) = &mut self.snippet_editor else { return };
        match m {
            Message::SnippetField(f, v) => {
                match f {
                    SnippetField::Title => ed.draft.title = v,
                    SnippetField::Category => ed.draft.category = v,
                    SnippetField::Cmd => ed.draft.cmd = v,
                }
                ed.error = None;
                ed.confirm_delete = false;
            }
            Message::SnippetDeleteAsk => ed.confirm_delete = true,
            Message::SnippetDelete => {
                let Some(i) = ed.index else { return };
                let mut list = self.snippets();
                if i < list.len() {
                    list.remove(i);
                }
                self.store_snippets(list);
            }
            Message::SnippetSave => {
                let Some(sn) = ed.draft.sanitize() else {
                    ed.error = Some(tr("이름과 명령을 입력하세요").into());
                    return;
                };
                let index = ed.index;
                let mut list = self.snippets();
                match index {
                    Some(i) if i < list.len() => list[i] = sn,
                    _ if list.len() >= settings::SNIPPETS_MAX => {
                        if let Some(ed) = &mut self.snippet_editor {
                            ed.error = Some(tf("스니펫은 {0}개까지 저장할 수 있습니다", &[&settings::SNIPPETS_MAX]));
                        }
                        return;
                    }
                    _ => list.push(sn),
                }
                self.store_snippets(list);
            }
            _ => {}
        }
    }

    fn store_snippets(&mut self, list: Vec<settings::Snippet>) {
        self.settings.snippets = Some(list);
        self.snippet_editor = None;
        self.persist_settings();
    }

    fn persist_settings(&mut self) {
        self.state_dirty = false;
        if let Some(p) = &self.settings_path
            && let Err(e) = self.settings.save(p)
        {
            self.notice = Some(tf("설정 저장 실패: {0}", &[&e]));
        }
    }

    fn open_settings(&mut self, tab: SettingsTab) {
        self.palette = None;
        self.ai.settings = None;
        self.settings_draft = Some(SettingsDraft {
            tab: SettingsTab::General,
            term_tab: TermTab::default(),
            s: self.settings.clone(),
            scrollback: self.settings.scrollback.to_string(),
            attach_lines: self.settings.ai_attach_lines.to_string(),
            error: None,
        });
        self.settings_tab(tab);
    }

    /// The AI page edits its own draft; it is loaded the first time the page is shown.
    fn settings_tab(&mut self, tab: SettingsTab) {
        let Some(d) = &mut self.settings_draft else { return };
        d.tab = tab;
        if tab == SettingsTab::Keys {
            self.refresh_keys();
        }
        if tab == SettingsTab::Ai && self.ai.settings.is_none() {
            self.ai.open_settings();
        }
    }

    fn close_settings(&mut self) {
        self.settings_draft = None;
        self.ai.settings = None;
        self.key_import = None;
        self.key_delete = None;
    }

    /// Imported keys live next to hosts.toml.
    fn keys_dir(&self) -> Option<PathBuf> {
        self.hosts_path.as_deref().and_then(Path::parent).map(|d| d.join("keys"))
    }

    pub(crate) fn refresh_keys(&mut self) {
        self.keys = crate::keys::discover(&self.home, self.keys_dir().as_deref());
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    fn update_key_import(&mut self, m: Message) -> Task<Message> {
        let Some(k) = &mut self.key_import else { return Task::none() };
        k.error = None;
        match m {
            Message::KeyImportName(v) => k.name = v,
            Message::KeyImportPassphrase(v) => k.passphrase = Zeroizing::new(v),
            Message::KeyImportNote(v) => k.note = v,
            Message::KeyImportPrivate(a) => {
                k.private.perform(a);
                let text = k.private.text();
                k.info = (!text.trim().is_empty()).then(|| coshell_ssh::keys::inspect(&text));
            }
            Message::KeyImportBrowse => {
                let start = self.home.join(".ssh");
                return Task::perform(
                    async move {
                        let f = rfd::AsyncFileDialog::new().set_directory(start).pick_file().await?;
                        let text = std::fs::read_to_string(f.path()).ok()?;
                        Some((f.file_name(), text))
                    },
                    Message::KeyImportLoaded,
                );
            }
            Message::KeyImportLoaded(Some((file, text))) => {
                if k.name.trim().is_empty() {
                    k.name = file;
                }
                k.private = text_editor::Content::with_text(text.trim());
                k.info = Some(coshell_ssh::keys::inspect(&text));
            }
            Message::KeyImportSave => self.save_key_import(),
            _ => {}
        }
        Task::none()
    }

    fn save_key_import(&mut self) {
        let dir = self.keys_dir();
        let Some(k) = &mut self.key_import else { return };
        let text = k.private.text();
        let info = match coshell_ssh::keys::inspect(&text) {
            Ok(i) => i,
            Err(e) => {
                k.error = Some(e);
                return;
            }
        };
        if !k.passphrase.is_empty()
            && let Err(e) = coshell_ssh::keys::check_passphrase(&text, &k.passphrase)
        {
            k.error = Some(e);
            return;
        }
        let Some(dir) = dir else {
            k.error = Some(tr("HOME 폴더를 찾을 수 없어 키를 저장하지 못했습니다").into());
            return;
        };
        let path = match crate::keys::save(&dir, &k.name, &text, info.public.as_deref(), &k.note) {
            Ok(p) => p,
            Err(e) => {
                k.error = Some(e);
                return;
            }
        };
        if !k.passphrase.is_empty()
            && let Err(e) = self.passwords.set(&conn::passphrase_key(&path), &k.passphrase)
        {
            self.notice = Some(tf("키 암호를 키체인에 저장하지 못했습니다: {0}", &[&e]));
        }
        self.key_import = None;
        self.refresh_keys();
    }

    fn save_settings(&mut self) {
        let ai_check = self.ai.check_settings();
        let Some(d) = &mut self.settings_draft else { return };
        if let Err(e) = ai_check {
            d.error = Some(e);
            d.tab = SettingsTab::Ai;
            return;
        }
        // A bad number: shown with the page (and tab) it is on.
        let scrollback = match number_in(tr("스크롤백 줄 수"), &d.scrollback, settings::SCROLLBACK_MIN, settings::SCROLLBACK_MAX) {
            Ok(n) => n,
            Err(e) => {
                d.error = Some(e);
                (d.tab, d.term_tab) = (SettingsTab::Terminal, TermTab::Scrolling);
                return;
            }
        };
        let attach_lines = match number_in(tr("AI 첨부 줄 수"), &d.attach_lines, settings::ATTACH_LINES_MIN, settings::ATTACH_LINES_MAX) {
            Ok(n) => n,
            Err(e) => {
                d.error = Some(e);
                d.tab = SettingsTab::General;
                return;
            }
        };
        // Remembered state is not edited in the dialog; keep what is current.
        let next = Settings {
            scrollback,
            ai_attach_lines: attach_lines,
            window: self.settings.window,
            ai_agent: self.settings.ai_agent,
            ..d.s.clone()
        };
        self.settings = next.sanitize();
        self.settings_draft = None;
        self.apply_settings();
        self.persist_settings();
        if let Err(e) = self.ai.save_settings() {
            self.notice = Some(tf("AI 설정 저장 실패: {0}", &[&e]));
        }
    }

    fn update_settings(&mut self, m: Message) {
        let Some(d) = &mut self.settings_draft else { return };
        d.error = None;
        match m {
            Message::SettingsFontSize(step) => {
                d.s.font_size = (d.s.font_size + f32::from(step)).clamp(settings::FONT_SIZE_MIN, settings::FONT_SIZE_MAX)
            }
            Message::SettingsLanguage(v) => d.s.language = v,
            Message::SettingsFontFamily(v) => d.s.font_family = v,
            Message::SettingsScheme(v) => d.s.scheme = v,
            Message::SettingsCursor(v) => d.s.cursor = v,
            Message::SettingsScrollback(v) => d.scrollback = v,
            Message::SettingsAttachLines(v) => d.attach_lines = v,
            Message::SettingsScrollbackStep(dir) => {
                d.scrollback = step_number(&d.scrollback, dir, settings::SCROLLBACK_STEP, settings::SCROLLBACK_MIN, settings::SCROLLBACK_MAX, settings::SCROLLBACK_DEFAULT)
            }
            Message::SettingsAttachLinesStep(dir) => {
                d.attach_lines =
                    step_number(&d.attach_lines, dir, settings::ATTACH_LINES_STEP, settings::ATTACH_LINES_MIN, settings::ATTACH_LINES_MAX, settings::ATTACH_LINES_DEFAULT)
            }
            Message::SettingsTermTab(t) => d.term_tab = t,
            Message::SettingsOptionMeta(v) => d.s.option_as_meta = v,
            Message::SettingsUpdateCheck(v) => d.s.update_check = v,
            _ => {}
        }
    }

    /// The active tab while its session is running.
    pub fn live_tab(&self) -> Option<&Tab> {
        self.active_tab().filter(|t| matches!(t.phase, Phase::Live(_)) && !t.exited)
    }

    fn live_session(&self) -> Option<&Session> {
        match self.active_tab() {
            Some(Tab { phase: Phase::Live(s), .. }) => Some(s),
            _ => None,
        }
    }

    /// Look up the search query in the active tab's scrollback.
    fn run_search(&mut self, forward: bool) {
        let Some(query) = self.search.as_ref().map(|s| s.query.clone()) else { return };
        // Literal search: the query is not a regex for the user.
        let found = match self.live_session() {
            Some(s) if !query.is_empty() => Some(s.search(&regex::escape(&query), forward)),
            _ => None,
        };
        if let Some(s) = &mut self.search {
            s.found = found;
        }
    }

    /// A connected SSH session: closing it kills remote work and tunnels.
    fn needs_close_confirm(&self, id: TabId) -> bool {
        self.tabs.iter().any(|t| t.id == id && !t.is_local() && !t.exited && matches!(t.phase, Phase::Live(_)))
    }

    /// Start a fresh shell in an exited local tab.
    fn restart_local(&mut self, id: TabId) -> Task<Message> {
        let (phase, task) = match Session::spawn_local(GridSize::DEFAULT) {
            Ok(s) => {
                self.configure_session(&s);
                live(id, s)
            }
            Err(e) => (Phase::Failed(tf("셸을 시작하지 못했습니다: {0}", &[&e])), Task::none()),
        };
        if let Some(tab) = self.tab_mut(id) {
            tab.live_since = matches!(phase, Phase::Live(_)).then(std::time::Instant::now);
            tab.phase = phase;
            tab.exited = false;
            tab.title.clear();
        }
        task
    }

    fn focus_terminal(&mut self) -> Task<Message> {
        if self.ask.as_ref().is_some_and(|(id, _)| Some(*id) == self.active) {
            return self.focus_ask();
        }
        self.term_focus = (self.term_focus.0 + 1, true);
        iced::advanced::widget::operate(iced::advanced::widget::operation::focusable::unfocus())
    }

    fn focus_run(&mut self) -> Task<Message> {
        self.term_focus = (self.term_focus.0 + 1, false);
        iced::widget::operation::focus(RUN_INPUT)
    }

    fn focus_ask(&mut self) -> Task<Message> {
        self.term_focus = (self.term_focus.0 + 1, false);
        iced::widget::operation::focus(ASK_INPUT)
    }

    /// Ask for the active tab's git branch when its prompt shows another folder, or a command
    /// has run since the last look (it may have switched branches).
    fn branch_tick(&mut self) -> Task<Message> {
        let Some(tab) = self.live_tab() else { return Task::none() };
        let Some((prompt, _)) = self.screen_of(tab).and_then(|s| s.current) else { return Task::none() };
        // A prompt that names no folder has no segments to fill.
        if prompt.sym.is_empty() {
            return Task::none();
        }
        let key = (prompt.cwd.clone(), tab.metas.len());
        if tab.git.asked.as_ref() == Some(&key) {
            return Task::none();
        }
        let (id, conn, cwd) = (tab.id, tab.conn.clone(), prompt.cwd);
        let local_dir = tab.is_local().then(|| crate::files::prompt_dir(&cwd, &self.home.to_string_lossy())).flatten();
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        // Another folder: the old branch is not this folder's. The same folder: it stays until the answer.
        if tab.git.asked.as_ref().is_none_or(|(old, _)| *old != cwd) {
            tab.git.branch = None;
        }
        tab.git.asked = Some(key.clone());
        let found = move |branch| Message::BranchFound(id, key, branch);
        match (conn, local_dir) {
            (Some(conn), _) => Task::perform(
                async move {
                    let out = tokio::time::timeout(crate::branch::TIMEOUT, conn.exec(crate::branch::SCRIPT, crate::branch::LIMIT)).await.ok()?.ok()?;
                    crate::branch::remote(&cwd, &String::from_utf8_lossy(&out.output))
                },
                found,
            ),
            (None, Some(dir)) => Task::perform(crate::branch::local(dir.into()), found),
            (None, None) => Task::none(),
        }
    }

    /// How far the conversation's entrance has played: 0 as it opens, 1 once it has settled.
    pub fn chat_intro(&self) -> f32 {
        // Tests look at the conversation the moment it opens: they see it settled, unless they set a moment of the entrance.
        #[cfg(test)]
        return self.intro_at.unwrap_or(1.0);
        #[cfg(not(test))]
        self.chat_opened.map_or(1.0, |(_, at)| played(at, CHAT_INTRO))
    }

    /// How far `tab`'s conversation has stepped aside for a command the assistant is running:
    /// 0 in place, 1 out of the way.
    pub fn chat_aside(&self, tab: TabId) -> f32 {
        // Tests see it where it is going.
        #[cfg(test)]
        return match self.aside {
            Some((id, going, _)) if id == tab && going => 1.0,
            _ => 0.0,
        };
        #[cfg(not(test))]
        match self.aside {
            Some((id, true, at)) if id == tab => played(at, ASIDE_IN),
            Some((id, false, at)) if id == tab => 1.0 - played(at, ASIDE_OUT),
            _ => 0.0,
        }
    }

    /// The conversation's width and height as drawn now.
    pub fn sheet_size(&self) -> (f32, f32) {
        #[cfg(test)]
        return crate::ui_term::sheet_target(self);
        #[cfg(not(test))]
        self.sheet_dims.map_or_else(|| crate::ui_term::sheet_target(self), |(w, h, _)| (w, h))
    }

    /// How far the open conversation's glass has come up (0 → 1), once it has poured out.
    pub fn chat_glass(&self) -> f32 {
        #[cfg(test)]
        return 1.0;
        #[cfg(not(test))]
        self.chat_opened.map_or(1.0, |(_, at)| played(at + CHAT_INTRO, GLASS_IN))
    }

    /// The conversation is moving aside or back.
    fn aside_moving(&self) -> bool {
        self.aside.is_some_and(|(_, going, at)| at.elapsed() < if going { ASIDE_IN } else { ASIDE_OUT } || at > std::time::Instant::now())
    }

    /// The tab whose conversation is on its way out, and how far its exit has played (0 → 1).
    /// None once it is over.
    pub fn chat_outro(&self) -> Option<(TabId, f32)> {
        #[cfg(test)]
        return self.outro_at.and_then(|o| self.chat_closed.map(|(id, _)| (id, o)));
        #[cfg(not(test))]
        self.chat_closed.map(|(id, at)| (id, played(at, CHAT_OUTRO))).filter(|(_, o)| *o < 1.0)
    }

    /// Show the conversation for `id`: the chat sheet over its terminal, with the dock in
    /// question mode. What is already typed there stays.
    fn open_chat(&mut self, id: TabId) -> Task<Message> {
        if !self.ask.as_ref().is_some_and(|(t, _)| *t == id) {
            self.ask = Some((id, "#".into()));
            self.ask_joined = false;
        }
        self.focus_ask()
    }

    /// Ask the AI from the terminal; the answer shows on the chat sheet.
    fn ask_from_terminal(&mut self, id: TabId, q: String) -> Task<Message> {
        let focus = self.open_chat(id);
        Task::batch([self.update(Message::AiSuggest(id, q, false)), focus])
    }

    /// Attach the active tab's recent output (masked) to its chat.
    fn attach_output(&mut self, id: TabId) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        let prod = tab.env == Env::Prod;
        let Phase::Live(s) = &tab.phase else { return };
        let raw = s.recent_text(self.settings.ai_attach_lines);
        if raw.trim().is_empty() {
            self.notice = Some(tr("첨부할 터미널 출력이 없습니다").into());
            return;
        }
        let (masked, secrets) = coshell_ai::redact::mask(&raw);
        let lines = masked.lines().count();
        let a = Attachment { label: tf("최근 출력 {0}줄", &[&lines]), masked, secrets };
        if prod {
            // Production output needs an explicit look before it can leave the machine.
            self.attach_confirm = Some((id, a));
        } else {
            tab.chat.attachment = Some(a);
        }
    }

    /// The blocks of a tab when block view applies (live, a prompt seen, no full-screen program).
    pub fn screen_of(&self, tab: &Tab) -> Option<crate::blocks::Screen> {
        let Phase::Live(s) = &tab.phase else { return None };
        if !self.settings.block_view || tab.exited || crate::blocks::alt_screen(s.term()) {
            return None;
        }
        let Some(sig) = tab.sig.as_ref() else {
            // No prompt seen yet: the shell is still starting (or logging in). What it prints
            // shows as the blocks' preamble instead of the raw terminal flashing up first. A
            // prompt that is never recognised gets the raw terminal after a while.
            return self.awaiting_prompt(tab).then(|| crate::blocks::Screen {
                preamble: coshell_term::styled_lines(s.term(), crate::blocks::BLOCK_ROWS),
                ..Default::default()
            });
        };
        let mut screen = crate::blocks::parse(&coshell_term::styled_lines(s.term(), crate::blocks::BLOCK_ROWS), sig);
        // Spaces typed at the end ("sudo ") are cut off with the line's trailing blanks;
        // the cursor still sits after them. (At an empty prompt they can't be told from
        // the prompt's own space.)
        if let Some((_, typed)) = screen.current.as_mut()
            && !typed.is_empty()
        {
            typed.extend(std::iter::repeat_n(' ', crate::blocks::cursor_gap(s.term())));
        }
        Some(screen)
    }

    /// How far the snippet cards' entrance has played (s since it began); None once over.
    pub fn snippets_intro(&self) -> Option<f32> {
        let n = self.snippets().len();
        self.panel_intro(SidebarTab::Snippets).filter(|e| *e < crate::motion::stagger_len(n))
    }

    /// How far the server rows' entrance has played (s since it began); None once over.
    pub fn servers_intro(&self) -> Option<f32> {
        self.panel_intro(SidebarTab::Servers).filter(|e| *e < crate::motion::SLIDE_LEN)
    }

    /// Seconds since panel `tab`'s list began its entrance, while it is the one showing.
    fn panel_intro(&self, tab: SidebarTab) -> Option<f32> {
        #[cfg(test)]
        return { let _ = tab; None };
        #[cfg(not(test))]
        self.panel_seen.as_ref().filter(|(t, _)| *t == tab).and(self.panel_shown).map(|at| at.elapsed().as_secs_f32())
    }

    /// How open server group `name` is while it folds (0 → 1); None when it is not moving.
    pub fn group_folding(&self, name: &str) -> Option<f32> {
        let (_, opening, at) = self.group_fold.as_ref().filter(|(g, ..)| g == name)?;
        // Tests see a fold as done.
        #[cfg(test)]
        let _ = (opening, at);
        #[cfg(test)]
        return None;
        #[cfg(not(test))]
        {
            let t = (at.elapsed().as_secs_f32() / crate::motion::FOLD).min(1.0);
            (t < 1.0).then(|| {
                let eased = 1.0 - (1.0 - t).powi(3);
                if *opening { eased } else { 1.0 - eased }
            })
        }
    }

    /// How far the flying command is (0 → 1); None once it has landed.
    pub fn flight_progress(&self) -> Option<f32> {
        self.flight.as_ref().map(|f| f.at.elapsed().as_secs_f32() / crate::motion::FLIGHT).filter(|p| *p < 1.0)
    }

    /// A live tab whose shell has not shown a prompt yet, within the time a prompt takes to come.
    pub fn awaiting_prompt(&self, tab: &Tab) -> bool {
        tab.sig.is_none() && tab.live_since.is_some_and(|at| at.elapsed() < PROMPT_WAIT)
    }

    /// Keys for the shell. In block view, Enter on `# question` asks the AI instead, Enter
    /// on a command records when it started, and Tab / → take the inline suggestion.
    fn terminal_input(&mut self, id: TabId, bytes: Vec<u8>) -> Task<Message> {
        let special = matches!(bytes.as_slice(), b"\r" | b"\t" | b"\x1b[C" | b"\x1bOC" | b"#");
        let screen = if special { self.tabs.iter().find(|t| t.id == id).and_then(|t| self.screen_of(t)) } else { None };
        // `#` while a program runs (no prompt to type it on) opens the app's input for an AI question.
        if bytes == b"#" && self.run_input.is_none() && screen.as_ref().is_some_and(|s| s.current.is_none()) {
            self.run_input = Some((id, "#".into()));
            self.run_joined = false;
            return self.focus_run();
        }
        let typed = screen.and_then(|s| s.current).map(|(_, typed)| typed);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        let Tab { phase: Phase::Live(s), exited: false, metas, .. } = tab else { return Task::none() };
        let Some(typed) = typed else {
            s.write(&bytes);
            return Task::none();
        };
        match bytes.as_slice() {
            b"\r" => {
                if let Some(q) = typed.trim_start().strip_prefix('#') {
                    // Clear the line in the shell (end, then kill to start) and ask the AI.
                    s.write(b"\x05\x15");
                    let q = q.trim().to_string();
                    if q.is_empty() {
                        return Task::none();
                    }
                    return self.ask_from_terminal(id, q);
                }
                if !typed.trim().is_empty() {
                    metas.push(crate::blocks::Meta::new(&typed, crate::blocks::Source::User));
                }
                s.write(&bytes);
            }
            // `#` at an empty prompt starts a question for the AI, typed in the app.
            b"#" if typed.is_empty() => {
                self.ask = Some((id, "#".into()));
                self.ask_joined = false;
                return self.focus_ask();
            }
            b"#" => s.write(&bytes),
            _ => match crate::blocks::ghost(&typed, metas) {
                // → only accepts at the end of the line.
                Some(rest) if bytes == b"\t" || crate::blocks::cursor_tail(s.term()) == 0 => s.write(rest.as_bytes()),
                _ => s.write(&bytes),
            },
        }
        Task::none()
    }

    /// Note when commands that were running are back at a prompt.
    fn block_tick(&mut self) {
        let done: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|t| t.metas.last().is_some_and(|m| m.took.is_none()))
            .filter(|t| match &t.phase {
                Phase::Live(s) => coshell_term::logical_lines(s.term(), 1).pop().is_some_and(|l| crate::blocks::sig_of(&l).is_some()),
                _ => true,
            })
            .map(|t| t.id)
            .collect();
        for id in done {
            if let Some(t) = self.tab_mut(id) {
                for m in t.metas.iter_mut().filter(|m| m.took.is_none()) {
                    m.took = Some(m.started.elapsed());
                }
            }
        }
    }

    /// Type `cmd` at the active terminal's prompt; `run` also presses Enter.
    fn type_into_terminal(&mut self, cmd: &str, run: bool) -> Task<Message> {
        let Some(Tab { phase: Phase::Live(s), exited: false, .. }) = self.active_tab() else {
            self.notice = Some(tr("열린 터미널이 없습니다").into());
            return Task::none();
        };
        let bracketed = s.term().lock().mode().contains(coshell_term::alacritty_terminal::term::TermMode::BRACKETED_PASTE);
        let bytes = if run { assist::run_bytes(cmd, bracketed) } else { assist::insert_bytes(cmd, bracketed) };
        match bytes {
            Some(b) => {
                s.write(&b);
                if run && let Some(t) = self.active.and_then(|id| self.tab_mut(id)) {
                    t.metas.push(crate::blocks::Meta::new(cmd, crate::blocks::Source::User));
                }
            }
            None => self.notice = Some(tr("여러 줄은 복사해서 사용").into()),
        }
        self.focus_terminal()
    }

    fn ai_send(&mut self, id: TabId) -> Task<Message> {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        let target = crate::ui_ai::target_label(tab);
        self.ai.send(id, &mut tab.chat, &target, self.settings.ai_agent)
    }

    fn new_local(&mut self) -> Task<Message> {
        self.host_view = false;
        let id = self.alloc_id();
        let (phase, task) = match Session::spawn_local(GridSize::DEFAULT) {
            Ok(s) => {
                self.configure_session(&s);
                live(id, s)
            }
            Err(e) => (Phase::Failed(tf("셸을 시작하지 못했습니다: {0}", &[&e])), Task::none()),
        };
        let live_since = matches!(phase, Phase::Live(_)).then(std::time::Instant::now);
        self.tabs.push(Tab {
            id,
            name: coshell_term::local_shell_name(),
            env: Env::None,
            phase,
            route: vec![],
            steps: vec![],
            title: String::new(),
            custom_name: None,
            exited: false,
            prompt: None,
            chat: Chat::default(),
            conn: None,
            tunnels: Vec::new(),
            alias: None,
            auto_forwards: Vec::new(),
            save_passwords: Vec::new(),
            metas: Vec::new(),
            git: Default::default(),
            sig: None,
            live_since,
            trend: Default::default(),
            watch: None,
            exited_at: None,
            stats: None,
            files: crate::files::Files::default(),
            spec: None,
        });
        self.active = Some(id);
        Task::batch([task, Task::done(Message::StatsTick)])
    }

    fn open_ssh(
        &mut self,
        name: String,
        chain: Vec<HostSpec>,
        opts: ConnectOptions,
        forwards: Vec<ForwardSpec>,
        alias_env: Env,
    ) -> Task<Message> {
        let id = self.alloc_id();
        let env = alias_env;
        self.tabs.push(Tab {
            id,
            name,
            env,
            phase: Phase::Connecting,
            route: vec![],
            steps: vec![],
            title: String::new(),
            custom_name: None,
            exited: false,
            prompt: None,
            chat: Chat::default(),
            conn: None,
            tunnels: Vec::new(),
            alias: None,
            auto_forwards: forwards,
            save_passwords: Vec::new(),
            metas: Vec::new(),
            git: Default::default(),
            sig: None,
            live_since: None,
            trend: Default::default(),
            watch: None,
            exited_at: None,
            stats: None,
            files: crate::files::Files::default(),
            spec: Some((chain, opts)),
        });
        self.active = Some(id);
        self.start_connect(id)
    }

    fn start_connect(&mut self, id: TabId) -> Task<Message> {
        let Some(tab) = self.tab_mut(id) else { return Task::none() };
        let Some((chain, opts)) = tab.spec.clone() else { return Task::none() };
        tab.phase = Phase::Connecting;
        tab.route = chain.iter().map(HostSpec::label).collect();
        tab.steps = vec![Step::Wait; chain.len()];
        tab.exited = false;
        tab.prompt = None;
        tab.conn = None;
        tab.watch = None;
        tab.files.reset();
        tab.tunnels.clear();
        tab.save_passwords.clear();
        let (events, driver) = conn::connect(chain, opts, self.passwords.clone());
        Task::batch([Task::run(events, move |e| Message::Conn(id, e)), Task::future(driver).discard()])
    }

    fn open_target(&mut self, name: &str, display: String) -> Task<Message> {
        let Some(kh) = self.known_hosts.clone() else {
            self.notice = Some(tr("HOME을 알 수 없어 known_hosts를 사용할 수 없습니다").into());
            return Task::none();
        };
        match self.config.resolve(name, &self.user) {
            Ok(chain) => {
                let forwards = self.config.entry(name).forwards;
                let env = self.host_store.env_of(name);
                let task = self.open_ssh(display, chain, app_opts(kh), forwards, env);
                if let Some(t) = self.tabs.last_mut() {
                    t.alias = Some(name.to_string());
                }
                task
            }
            Err(e) => {
                self.notice = Some(e);
                Task::none()
            }
        }
    }

    // ------------------------------------------------------------ palette

    pub fn palette_items(&self) -> Vec<PaletteItem> {
        let q = self.palette.as_ref().map(|p| p.query.trim().to_lowercase()).unwrap_or_default();
        let mut items: Vec<PaletteItem> = self
            .hosts
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                q.is_empty()
                    || h.alias.to_lowercase().contains(&q)
                    || self.display_of(&h.alias).to_lowercase().contains(&q)
                    || h.host().to_lowercase().contains(&q)
                    || h.user.as_deref().is_some_and(|u| u.to_lowercase().contains(&q))
            })
            .map(|(i, _)| PaletteItem::Host(i))
            .collect();
        let exact = self.hosts.iter().any(|h| h.alias.eq_ignore_ascii_case(&q));
        if !q.is_empty() && !exact && !q.contains(char::is_whitespace) {
            items.push(PaletteItem::Direct(q.clone()));
        }
        if q.is_empty() || "새 로컬 셸 new local shell".contains(&q) {
            items.push(PaletteItem::NewLocal);
        }
        if q.is_empty() || "새 서버 추가 new server host".contains(&q) {
            items.push(PaletteItem::NewHost);
        }
        if q.is_empty() || "서버 관리 servers".contains(&q) {
            items.push(PaletteItem::Servers);
        }
        if q.is_empty() || "설정 환경설정 settings preferences".contains(&q) {
            items.push(PaletteItem::Settings);
        }
        if q.is_empty() || "coshell 정보 버전 about version".contains(&q) {
            items.push(PaletteItem::About);
        }
        let live = self.live_tab().is_some();
        let ssh = self.live_tab().is_some_and(|t| !t.is_local());
        let actions = [
            (live, "ai 코파일럿 헬스체크 진단 health check", PaletteItem::AiCheck),
            (live, "ai 출력 첨부 attach output", PaletteItem::AiAttach),
            (self.active.is_some(), "ai 새 대화 new chat", PaletteItem::NewChat),
            (ssh, "포트 터널 tunnel port forward", PaletteItem::Tunnels),
            (live, "터미널 화면 지우기 clear", PaletteItem::ClearTerm),
        ];
        for (ok, keys, item) in actions {
            if ok && (q.is_empty() || keys.contains(&q)) {
                items.push(item);
            }
        }
        items
    }

    fn pick(&mut self, item: PaletteItem) -> Task<Message> {
        self.palette = None;
        match item {
            PaletteItem::NewLocal => self.new_local(),
            PaletteItem::NewHost => self.open_editor(None),
            PaletteItem::Servers => {
                self.host_view = true;
                Task::none()
            }
            PaletteItem::Settings => {
                self.open_settings(SettingsTab::General);
                Task::none()
            }
            PaletteItem::About if self.about => Task::none(),
            PaletteItem::About => self.update(Message::About),
            PaletteItem::Host(i) => {
                let Some(alias) = self.hosts.get(i).map(|h| h.alias.clone()) else { return Task::none() };
                self.connect_alias(&alias)
            }
            PaletteItem::Direct(q) => self.open_target(&q, q.clone()),
            PaletteItem::AiCheck => self.update(Message::AiDiagnose),
            PaletteItem::ClearTerm => self.update(Message::TermClear),
            PaletteItem::Tunnels => self.update(Message::TunnelPanel),
            PaletteItem::AiAttach | PaletteItem::NewChat => {
                let Some(id) = self.active else { return Task::none() };
                self.update(if item == PaletteItem::AiAttach { Message::AiAttach(id) } else { Message::AiNewChat(id) })
            }
        }
    }

    // ------------------------------------------------------------ update

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        // The conversation just opened or closed for a tab (however that came about): its
        // entrance or exit starts now. One that turns back half way goes back from where it got to.
        let chatting = self.ask.as_ref().map(|(id, _)| *id);
        let was = self.chat_opened.map(|(id, _)| id);
        if chatting != was {
            let now = std::time::Instant::now();
            if let Some((old, at)) = self.chat_opened {
                self.chat_closed = Some((old, now - CHAT_OUTRO.mul_f32(1.0 - played(at, CHAT_INTRO))));
            }
            self.chat_opened = chatting.map(|id| match self.chat_closed {
                Some((closing, at)) if closing == id => {
                    self.chat_closed = None;
                    (id, now - CHAT_INTRO.mul_f32(1.0 - played(at, CHAT_OUTRO)))
                }
                _ => (id, now),
            });
        }
        // The conversation glides to the size the window and its sides ask for; closed, it
        // simply takes it, so it opens at the right size.
        let target = crate::ui_term::sheet_target(self);
        let now = std::time::Instant::now();
        let showing = self.ask.is_some() || self.chat_outro().is_some();
        self.sheet_dims = Some(match self.sheet_dims {
            Some((w, h, at)) if showing => {
                let k = 1.0 - (-(now - at).as_secs_f32().min(0.1) / SHEET_EASE).exp();
                (w + (target.0 - w) * k, h + (target.1 - h) * k, now)
            }
            _ => (target.0, target.1, now),
        });
        // A command the assistant typed is running in the open conversation's terminal: the
        // conversation steps aside so it can be watched, and comes back when it is done.
        let running = self.ask.as_ref().map(|(id, _)| *id).filter(|id| {
            self.tabs.iter().any(|t| t.id == *id && t.chat.turns.iter().any(|turn| turn.execs.iter().any(|e| e.state == crate::ai::ExecState::Running)))
        });
        let aside_for = self.aside.and_then(|(id, going, _)| going.then_some(id));
        if running != aside_for {
            let now = std::time::Instant::now();
            match (running, self.aside) {
                // Going aside, from wherever it had got to on its way back.
                (Some(id), _) => {
                    let had = self.chat_aside(id);
                    self.aside = Some((id, true, now - ASIDE_IN.mul_f32(had.clamp(0.0, 1.0))));
                }
                // Done: back once it has been aside a moment, so a quick command does not flicker.
                (None, Some((id, true, at))) => {
                    let back = (at + ASIDE_IN + ASIDE_HOLD).max(now);
                    self.aside = Some((id, false, back));
                }
                (None, _) => {}
            }
        }
        // The orb holds the conversation's wave: it rolls while the conversation is open, and
        // speaks while a reply comes.
        self.face.turn = (self.wave * 100.0) as u16;
        self.face.voice = self.active_tab().is_some_and(|t| t.chat.is_streaming());
        // The side panel's list makes its entrance when a panel comes on screen or the search changes.
        let panel = self.settings.sidebar_open.then(|| (self.sidebar_tab, self.host_filter.clone()));
        if panel != self.panel_seen {
            if panel.is_some() {
                self.panel_shown = Some(std::time::Instant::now());
            }
            self.panel_seen = panel;
        }
        // Whatever just happened may have put a connected tab's file panel on screen.
        Task::batch([task, self.ensure_files()])
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Conn(id, ev) => self.on_conn(id, ev),
            Message::Files(id, m) => self.update_files(id, m),
            Message::FileDropped(path) => {
                self.file_drag = false;
                self.drop_file(path)
            }
            Message::FileDrag(over) => {
                self.file_drag = over;
                Task::none()
            }
            Message::Term(id, ev) => {
                if let Some(tab) = self.tab_mut(id) {
                    match ev {
                        TermEvent::Wakeup => {
                            if let Phase::Live(s) = &tab.phase {
                                s.clear_dirty();
                                // A bare prompt at the bottom tells how prompt lines look here.
                                if let Some(last) = coshell_term::logical_lines(s.term(), 1).pop()
                                    && let Some(sig) = crate::blocks::sig_of(&last)
                                {
                                    tab.sig = Some(sig);
                                }
                            }
                        }
                        TermEvent::Title(t) => tab.title = t,
                        TermEvent::Bell => {}
                        TermEvent::Exited => {
                            tab.exited = true;
                            tab.exited_at = Some(std::time::Instant::now());
                            // The connection is gone with the shell; so are its forwards.
                            tab.tunnels.clear();
                            tab.conn = None;
                            tab.watch = None;
                            tab.files.reset();
                        }
                    }
                }
                Task::none()
            }
            Message::Input(id, bytes) => self.terminal_input(id, bytes),
            Message::Resize(id, size) => {
                if let Some(Tab { phase: Phase::Live(s), .. }) = self.tab_mut(id) {
                    s.resize(size);
                }
                Task::none()
            }
            Message::Activate(id) => {
                // Clicks inside the rename field also press the tab: keep editing.
                if self.rename.as_ref().is_some_and(|(t, _)| *t == id) {
                    return Task::none();
                }
                let now = std::time::Instant::now();
                let again = self.active == Some(id)
                    && self.last_tab_click.is_some_and(|(t, at)| t == id && now.duration_since(at) < TAB_DOUBLE_CLICK);
                self.last_tab_click = Some((id, now));
                self.active = Some(id);
                if again && let Some(name) = self.active_tab().map(|t| t.display_name().to_string()) {
                    self.rename = Some((id, name));
                    return Task::batch([iced::widget::operation::focus(RENAME_INPUT), iced::widget::operation::select_all(RENAME_INPUT)]);
                }
                self.rename = None;
                let stats = if self.tabs.iter().any(|t| t.id == id && t.stats.is_none()) { Task::done(Message::StatsTick) } else { Task::none() };
                Task::batch([stats, self.focus_prompt()])
            }
            Message::TabRename(text) => {
                if let Some((_, name)) = &mut self.rename {
                    *name = text;
                }
                Task::none()
            }
            Message::TabRenameCommit => {
                if let Some((id, name)) = self.rename.take() {
                    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(TAB_NAME_MAX_CHARS).collect();
                    if let Some(tab) = self.tab_mut(id) {
                        // An empty name goes back to the automatic one.
                        tab.custom_name = (!name.is_empty()).then_some(name);
                    }
                }
                self.focus_terminal()
            }
            Message::TabRenameCancel => {
                self.rename = None;
                self.focus_terminal()
            }
            Message::InstallMenu => {
                // Not in `boot`: winit installs its default menu when launching finishes, after boot.
                #[cfg(target_os = "macos")]
                if let Err(e) = crate::menu::install() {
                    self.notice = Some(tf("메뉴 막대를 만들지 못했습니다: {0}", &[&e]));
                }
                Task::none()
            }
            Message::TermCopy => match self.live_session().and_then(Session::selection_text) {
                Some(text) => iced::clipboard::write(text),
                None => Task::none(),
            },
            Message::TermPaste => iced::clipboard::read().map(Message::TermPasted),
            Message::TermPasted(text) => {
                // Only when the terminal owns the keyboard: a dialog's field must not leak into the shell.
                if let (Some(text), Some(tab)) = (text, self.active_tab())
                    && self.terminal_active(tab)
                    && !tab.exited
                    && let Phase::Live(s) = &tab.phase
                {
                    let bracketed = s.term().lock().mode().contains(coshell_term::alacritty_terminal::term::TermMode::BRACKETED_PASTE);
                    s.write(&crate::terminal::paste_bytes(&text, bracketed));
                }
                Task::none()
            }
            Message::UpdateCheck => {
                if self.update_busy || !self.settings.update_check {
                    return Task::none();
                }
                Task::perform(crate::update::check(), Message::UpdateChecked)
            }
            Message::UpdateChecked(r) => {
                if self.about_check.is_some() {
                    self.about_check = Some(match &r {
                        Ok(_) => AboutCheck::Done,
                        Err(e) => AboutCheck::Failed(e.clone()),
                    });
                }
                match r {
                    Ok(Some(rel)) => {
                        // Say it once per version; the status bar keeps offering it.
                        if self.update.as_ref().map(|u| &u.version) != Some(&rel.version) {
                            self.notice = Some(tf("CoShell {0}이 나왔습니다. 상태바에서 업데이트할 수 있어요.", &[&rel.version]));
                        }
                        self.update = Some(rel);
                    }
                    Ok(None) => self.update = None,
                    Err(_) => {} // offline or unreachable: try again next time, quietly
                }
                Task::none()
            }
            Message::UpdateAsk => {
                self.update_confirm = self.update.is_some();
                Task::none()
            }
            Message::UpdateCancel => {
                if !self.update_busy {
                    self.update_confirm = false;
                }
                Task::none()
            }
            Message::UpdateInstall => {
                let Some(rel) = self.update.clone() else { return Task::none() };
                let Some(bundle) = crate::update::running_bundle() else {
                    // A development build: there is no app bundle to replace.
                    self.update_confirm = false;
                    return self.update(Message::OpenLink(rel.page));
                };
                self.update_busy = true;
                Task::perform(crate::update::install(rel, bundle), Message::UpdateInstalled)
            }
            Message::UpdateInstalled(r) => {
                self.update_busy = false;
                match r.and_then(|bundle| crate::update::relaunch(&bundle)) {
                    Ok(()) => {
                        // Quit for good, now: the new version opens only once this process is
                        // gone, and nothing is saved at exit beyond the settings.
                        self.persist_settings();
                        std::process::exit(0)
                    }
                    Err(e) => {
                        self.update_confirm = false;
                        self.notice = Some(tf("업데이트하지 못했습니다: {0}", &[&e]));
                        Task::none()
                    }
                }
            }
            Message::OpenLink(url) => {
                // Terminal output is untrusted: web links only, nothing a launcher could misread.
                let web = url.starts_with("http://") || url.starts_with("https://");
                if !web || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    self.notice = Some(tr("열 수 없는 링크입니다").into());
                } else if let Err(e) = open_url(&url) {
                    self.notice = Some(tf("브라우저를 열 수 없습니다: {0}", &[&e]));
                }
                Task::none()
            }
            Message::NoticeDismiss => {
                self.notice = None;
                Task::none()
            }
            Message::SidebarResizeStart => {
                self.resizing = Some(Divider::Sidebar);
                Task::none()
            }
            Message::ChatResizeStart => {
                self.resizing = Some(Divider::Chat);
                Task::none()
            }
            Message::AiResizeTo(x) => {
                let w = self.settings.window.width;
                match self.resizing {
                    Some(Divider::Sidebar) => {
                        // The panel starts where the dock ends.
                        let dock = crate::ui_sidebar::DOCK_W;
                        let room = (w - dock - TERMINAL_MIN_W).max(settings::SIDEBAR_W_MIN);
                        let max = settings::SIDEBAR_W_MAX.min(room);
                        self.settings.sidebar_width = (x - dock).clamp(settings::SIDEBAR_W_MIN, max);
                    }
                    Some(Divider::Chat) => {
                        // Centred over the terminal: the side held is as far from the middle as
                        // the other one.
                        let (left, right) = crate::ui_term::chat_room(self);
                        let middle = (left + right) / 2.0;
                        let room = crate::ui_term::chat_span(left, right);
                        let least = (settings::CHAT_W_MIN / room).max(settings::CHAT_PART_MIN);
                        self.settings.chat_part = Some((2.0 * (x - middle).abs() / room).clamp(least.min(settings::CHAT_PART_MAX), settings::CHAT_PART_MAX));
                    }
                    None => return Task::none(),
                }
                self.state_dirty = true;
                Task::none()
            }
            Message::AiResizeEnd => {
                self.resizing = None;
                Task::none()
            }
            Message::SidebarToggle => {
                self.settings.sidebar_open = !self.settings.sidebar_open;
                self.state_dirty = true;
                Task::none()
            }
            Message::StatusBarToggle => {
                self.settings.statusbar_open = !self.settings.statusbar_open;
                self.state_dirty = true;
                Task::none()
            }
            Message::SidebarTab(t) => {
                self.sidebar_tab = t;
                Task::none()
            }
            Message::WaveTick => {
                let busy = self.active_tab().is_some_and(|t| t.chat.is_streaming());
                self.wave = (self.wave + if busy { WAVE_STEP_BUSY } else { WAVE_STEP }) % WAVE_PERIOD;
                // The light's own clock runs on real time, and its voice eases in and out.
                let now = std::time::Instant::now();
                let dt = self.light_at.map_or(0.0, |was| (now - was).as_secs_f32().min(0.1));
                self.light_at = Some(now);
                self.face.at = (self.face.at + dt) % LIGHT_PERIOD;
                let to = if busy { 1.0 } else { 0.0 };
                self.face.level += (to - self.face.level) * (1.0 - (-dt / VOICE_EASE).exp());
                Task::none()
            }
            // The dock: a panel's button opens it, and closes it when it is the one showing.
            Message::DockTab(t) => {
                if self.settings.sidebar_open && self.sidebar_tab == t {
                    return self.update(Message::SidebarToggle);
                }
                self.settings.sidebar_open = true;
                self.state_dirty = true;
                self.update(Message::SidebarTab(t))
            }
            Message::GroupToggle(g) => {
                let opening = match self.collapsed_groups.iter().position(|x| *x == g) {
                    Some(i) => {
                        self.collapsed_groups.remove(i);
                        true
                    }
                    None => {
                        self.collapsed_groups.push(g.clone());
                        false
                    }
                };
                self.group_fold = Some((g, opening, std::time::Instant::now()));
                Task::none()
            }
            Message::Snippet(i, run) => match self.snippets().get(i) {
                Some(sn) => {
                    let cmd = sn.cmd.clone();
                    let typed = self.type_into_terminal(&cmd, run);
                    // Where the card and the dock are, for the command's flight between them.
                    let bounds = |id: String| iced::widget::selector::find(iced::widget::Id::from(id)).map(|t| t.and_then(|t| t.visible_bounds()));
                    let launch = bounds(crate::ui_sidebar::snippet_card_id(i))
                        .then(move |card| bounds(crate::ui_term::DOCK.to_string()).map(move |dock| (card, dock)))
                        .map(move |(card, dock)| Message::SnippetLaunch(i, cmd.clone(), card, dock));
                    Task::batch([typed, launch])
                }
                None => Task::none(),
            },
            Message::SnippetHover(h) => {
                if h != self.snippet_hover.map(|(i, _)| i) {
                    self.snippet_hover = h.map(|i| (i, std::time::Instant::now()));
                }
                Task::none()
            }
            Message::SnippetLaunch(card, cmd, from, to) => {
                // Without the card on screen there is nothing to fly from. Without the dock
                // (a full-screen program has the terminal) it lands at the terminal's foot.
                let Some(from) = from else { return Task::none() };
                let to = to.map_or_else(
                    || iced::Point::new(self.settings.window.width / 2.0, self.settings.window.height - 60.0),
                    |d| iced::Point::new(d.x + 72.0, d.center_y()),
                );
                self.flight = Some(SnippetFlight { card, cmd, from: from.center(), to, at: std::time::Instant::now() });
                Task::none()
            }
            Message::SnippetNew => {
                self.snippet_editor = Some(SnippetEditor::default());
                Task::none()
            }
            Message::SnippetEdit(i) => {
                if let Some(draft) = self.snippets().into_iter().nth(i) {
                    self.snippet_editor = Some(SnippetEditor { index: Some(i), draft, ..SnippetEditor::default() });
                }
                Task::none()
            }
            Message::SnippetEditorClose => {
                self.snippet_editor = None;
                Task::none()
            }
            m @ (Message::SnippetField(..) | Message::SnippetSave | Message::SnippetDeleteAsk | Message::SnippetDelete) => {
                self.update_snippet_editor(m);
                Task::none()
            }
            Message::TermInsert(cmd) => self.type_into_terminal(&cmd, false),
            Message::TermClear => {
                let Some(id) = self.active else { return Task::none() };
                if let Some(t) = self.tab_mut(id)
                    && let Phase::Live(s) = &t.phase
                    && !t.exited
                {
                    s.write(b"\x0c");
                    t.metas.clear();
                }
                // Once the shell has redrawn its prompt, the old screen is in the scrollback: drop it.
                let later = Task::perform(tokio::time::sleep(Duration::from_millis(150)), move |_| Message::ClearHistory(id));
                Task::batch([later, self.focus_terminal()])
            }
            Message::ClearHistory(id) => {
                if let Some(Tab { phase: Phase::Live(s), .. }) = self.tab_mut(id) {
                    s.term().lock().grid_mut().clear_history();
                }
                Task::none()
            }
            Message::StatsTick => {
                // Every connected server is watched over one channel of its own, started here
                // (and started again if it ended). This computer is asked while it is in front.
                let mut tasks = Vec::new();
                for t in self.tabs.iter_mut().filter(|t| matches!(t.phase, Phase::Live(_)) && !t.exited && t.watch.is_none()) {
                    if let (Some(c), false) = (&t.conn, t.is_local()) {
                        let id = t.id;
                        let (task, handle) = Task::run(crate::metrics::watch(c.clone()), move |r| Message::Stats(id, r)).abortable();
                        t.watch = Some(handle.abort_on_drop());
                        tasks.push(task);
                    }
                }
                if let Some(id) = self.live_tab().filter(|t| t.is_local()).map(|t| t.id) {
                    tasks.push(Task::perform(crate::metrics::local(), move |r| Message::Stats(id, r)));
                }
                Task::batch(tasks)
            }
            Message::Stats(id, r) => {
                // A watch that ended: the next tick starts another, if the server is still there.
                // One that never gave a reading is left be (not a system it can read, or the
                // server allows no more channels): asking again every tick would only pester it.
                if let (Some(t), Err(e)) = (self.tab_mut(id), &r)
                    && e == crate::metrics::WATCH_ENDED
                {
                    t.watch = None;
                }
                if let (Some(t), Ok(st)) = (self.tab_mut(id), r) {
                    // The OS name is read once; keep it when a later poll misses it.
                    let os = st.os.clone().or_else(|| t.stats.as_ref().and_then(|o| o.os.clone()));
                    let st = crate::metrics::Stats { os, ..st };
                    t.trend.push(t.stats.as_ref(), &st);
                    t.stats = Some(st);
                }
                Task::none()
            }
            Message::BlockTick => {
                self.block_tick();
                Task::none()
            }
            Message::FaceBlink => {
                self.face.blink = true;
                // Async block: the timer is made when the task runs, on iced's runtime.
                Task::perform(async { tokio::time::sleep(BLINK_FOR).await }, |_| Message::FaceBlinkEnd)
            }
            Message::FaceBlinkEnd => {
                self.face.blink = false;
                Task::none()
            }
            Message::BranchTick => self.branch_tick(),
            Message::BranchFound(id, key, branch) => {
                // Unless the prompt has moved on since.
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id).filter(|t| t.git.asked.as_ref() == Some(&key)) {
                    tab.git.branch = branch;
                }
                Task::none()
            }
            Message::Scrolled(area) => {
                crate::ui::show_scrollbar(area, 1.0);
                self.scrolled_at = Some(std::time::Instant::now());
                Task::none()
            }
            Message::ScrollbarTick => {
                // Scrolling stopped a moment ago: fade the bar out, then forget it.
                if let Some(over) = self.scrolled_at.and_then(|at| at.elapsed().checked_sub(SCROLLBAR_LINGER)) {
                    let left = 1.0 - over.as_secs_f32() / SCROLLBAR_FADE.as_secs_f32();
                    if left > 0.0 {
                        crate::ui::fade_scrollbar(left);
                    } else {
                        crate::ui::show_scrollbar(0, 0.0);
                        self.scrolled_at = None;
                    }
                }
                Task::none()
            }
            Message::FoldTick => {
                let now = std::time::Instant::now();
                let start = match self.fold_clock {
                    Some((start, last)) if now.duration_since(last) < FOLD_RESTART => start,
                    _ => now,
                };
                self.fold_clock = Some((start, now));
                self.fold = now.duration_since(start).as_secs_f32() % crate::ui_status::CYCLE_SECS;
                Task::none()
            }
            Message::FaceGlance => {
                self.glance_step = (self.glance_step + 1) % GLANCE.len();
                self.face.look = GLANCE[self.glance_step];
                Task::none()
            }
            Message::BlockHover(h) => {
                self.block_hover = h;
                Task::none()
            }
            Message::BlockAsk(id, cmd, output) => {
                let prod = self.tabs.iter().find(|t| t.id == id).is_some_and(|t| t.env == Env::Prod);
                let (masked, secrets) = coshell_ai::redact::mask(&format!("$ {cmd}\n{output}"));
                let a = Attachment { label: tf("블록: {0}", &[&cmd.chars().take(40).collect::<String>()]), masked, secrets };
                let question = tf("방금 실행한 `{0}` 결과를 분석하고 필요한 조치를 알려줘.", &[&cmd]);
                if let Some(c) = self.chat_mut(id) {
                    c.draft = text_editor::Content::with_text(&question);
                }
                if prod {
                    // Production output needs an explicit look before it can leave the machine;
                    // the question then waits in the chat's field to be sent.
                    self.attach_confirm = Some((id, a));
                    self.ask = Some((id, format!("#{question}")));
                    self.ask_joined = false;
                    return Task::none();
                }
                if let Some(c) = self.chat_mut(id) {
                    c.attachment = Some(a);
                }
                let focus = self.open_chat(id);
                Task::batch([self.ai_send(id), focus])
            }
            Message::FocusTerminal => self.focus_terminal(),
            Message::AskInput(text) => {
                if text.is_empty() {
                    self.ask = None;
                    return self.focus_terminal();
                }
                if let Some((_, q)) = &mut self.ask {
                    *q = crate::hangul::join_split(q, &text, &mut self.ask_joined).unwrap_or(text);
                }
                Task::none()
            }
            Message::AskSubmit => {
                let Some((id, text)) = self.ask.clone() else { return Task::none() };
                let q = text.trim_start().trim_start_matches('#').trim().to_string();
                // Nothing to send (no question, no attached output), or a reply is still coming: what is typed waits.
                let Some(chat) = self.tabs.iter().find(|t| t.id == id).map(|t| &t.chat) else { return Task::none() };
                if (q.is_empty() && chat.attachment.is_none()) || chat.is_streaming() {
                    return Task::none();
                }
                // Sent: the field stays open for the next question, like a chat.
                self.ask = Some((id, "#".into()));
                self.ask_joined = false;
                self.ask_from_terminal(id, q)
            }
            Message::AskCancel => {
                self.ask = None;
                self.focus_terminal()
            }
            Message::RunInput(text) => {
                let Some(id) = self.active else { return Task::none() };
                if text.is_empty() {
                    self.run_input = None;
                    return self.focus_terminal();
                }
                let joined = match &self.run_input {
                    Some((_, old)) => crate::hangul::join_split(old, &text, &mut self.run_joined),
                    None => None,
                };
                self.run_input = Some((id, joined.unwrap_or(text)));
                Task::none()
            }
            Message::RunSubmit => {
                let Some((id, text)) = self.run_input.take() else { return Task::none() };
                let focus = self.focus_terminal();
                if let Some(q) = text.trim_start().strip_prefix('#') {
                    let q = q.trim().to_string();
                    return if q.is_empty() { focus } else { Task::batch([focus, self.ask_from_terminal(id, q)]) };
                }
                if let Some(Tab { phase: Phase::Live(s), exited: false, .. }) = self.tab_mut(id) {
                    s.write(format!("{text}\r").as_bytes());
                }
                focus
            }
            Message::RunCancel => {
                self.run_input = None;
                self.focus_terminal()
            }
            Message::AiDiagnose => {
                let Some(id) = self.active else { return Task::none() };
                self.ask_from_terminal(id, tr("이 서버의 현재 상태(디스크, 메모리, 부하)를 빠르게 진단해줘").into())
            }
            Message::ProdGuard => {
                self.prod_guard = !self.prod_guard;
                self.notice = Some(
                    if self.prod_guard {
                        tr("운영 안전 잠금을 켰습니다: 운영 서버의 변경 명령은 한 번 더 확인합니다")
                    } else {
                        tr("운영 안전 잠금을 껐습니다: 위험 명령만 한 번 더 확인합니다")
                    }
                    .into(),
                );
                Task::none()
            }
            Message::AiRunCancel(id) => {
                if let Some(c) = self.chat_mut(id) {
                    c.run_confirm = None;
                }
                Task::none()
            }
            Message::Close(id) => {
                if self.needs_close_confirm(id) {
                    self.close_confirm = Some(id);
                } else {
                    self.close(id);
                }
                Task::none()
            }
            Message::CloseConfirmed(id) => {
                self.close_confirm = None;
                self.close(id);
                Task::none()
            }
            Message::CloseCancel => {
                self.close_confirm = None;
                Task::none()
            }
            Message::Retry(id) => {
                if let Some(t) = self.tab_mut(id) {
                    t.exited_at = None;
                }
                if self.tabs.iter().any(|t| t.id == id && t.is_local()) {
                    self.restart_local(id)
                } else {
                    self.start_connect(id)
                }
            }
            Message::SearchQuery(q) => {
                if let Some(s) = &mut self.search {
                    s.query = q;
                }
                // A new query starts over from the bottom of the view.
                if let Some(s) = self.live_session() {
                    s.clear_selection();
                }
                self.run_search(false);
                Task::none()
            }
            Message::SearchNext(forward) => {
                self.run_search(forward);
                Task::none()
            }
            Message::SearchClose => {
                self.search = None;
                self.focus_terminal()
            }
            Message::NewLocal => self.new_local(),
            Message::OpenPalette => {
                self.palette = Some(Palette { query: String::new(), selected: 0 });
                iced::widget::operation::focus(PALETTE_INPUT)
            }
            Message::ClosePalette => {
                self.palette = None;
                self.focus_prompt()
            }
            Message::PaletteQuery(q) => {
                if let Some(p) = &mut self.palette {
                    p.query = q;
                    p.selected = 0;
                }
                Task::none()
            }
            Message::PaletteMove(d) => {
                let n = self.palette_items().len();
                if let Some(p) = &mut self.palette
                    && n > 0
                {
                    p.selected = (p.selected as i32 + d).rem_euclid(n as i32) as usize;
                }
                Task::none()
            }
            Message::PaletteSubmit => {
                let sel = self.palette.as_ref().map_or(0, |p| p.selected);
                match self.palette_items().get(sel).cloned() {
                    Some(item) => self.pick(item),
                    None => Task::none(),
                }
            }
            Message::PalettePick(item) => self.pick(item),
            Message::HostKeyAnswer(id, d) => {
                if let Some(tab) = self.tab_mut(id)
                    && let Some(Pending::HostKey { reply, query, confirm }) = tab.prompt.take()
                {
                    // Replacing a changed key requires typing the host name.
                    let allowed = d != HostKeyDecision::ReplaceAndSave || confirm == query.host;
                    let _ = reply.send(if allowed { d } else { HostKeyDecision::Reject });
                }
                Task::none()
            }
            Message::HostKeyConfirm(id, text) => {
                if let Some(Tab { prompt: Some(Pending::HostKey { confirm, .. }), .. }) = self.tab_mut(id) {
                    *confirm = text;
                }
                Task::none()
            }
            Message::PromptInput(id, i, text) => {
                if let Some(Tab { prompt: Some(Pending::Interactive { answers, .. }), .. }) = self.tab_mut(id)
                    && let Some(a) = answers.get_mut(i)
                {
                    *a = Zeroizing::new(text);
                }
                Task::none()
            }
            Message::PromptSave(id, on) => {
                if let Some(Tab { prompt: Some(Pending::Interactive { save, .. }), .. }) = self.tab_mut(id) {
                    *save = on;
                }
                Task::none()
            }
            Message::PromptSubmit(id) => {
                if let Some(tab) = self.tab_mut(id)
                    && let Some(Pending::Interactive { query, reply, answers, save }) = tab.prompt.take()
                {
                    let hop = tab.spec.as_ref().and_then(|(chain, _)| chain.get(query.hop));
                    if let (true, true, Some(h), Some(pw)) = (save, query.password, hop, answers.first()) {
                        let key = conn::password_key(h);
                        tab.save_passwords.retain(|(k, _)| *k != key);
                        tab.save_passwords.push((key, pw.clone()));
                    }
                    let _ = reply.send(Some(answers));
                }
                Task::none()
            }
            Message::PromptCancel(id) => {
                if let Some(tab) = self.tab_mut(id) {
                    match tab.prompt.take() {
                        Some(Pending::Interactive { reply, .. }) => {
                            let _ = reply.send(None);
                        }
                        Some(Pending::HostKey { reply, .. }) => {
                            let _ = reply.send(HostKeyDecision::Reject);
                        }
                        None => {}
                    }
                }
                Task::none()
            }
            Message::Shortcut(s) => self.on_shortcut(s),
            Message::SettingsOpen => {
                self.open_settings(SettingsTab::General);
                Task::none()
            }
            Message::SettingsTab(t) => {
                self.settings_tab(t);
                Task::none()
            }
            Message::Composing(on) => {
                self.composing = on;
                Task::none()
            }
            Message::KeyImportOpen => {
                self.key_import = Some(KeyImport::default());
                Task::none()
            }
            Message::KeyImportClose => {
                self.key_import = None;
                Task::none()
            }
            m @ (Message::KeyImportName(_)
            | Message::KeyImportPrivate(_)
            | Message::KeyImportBrowse
            | Message::KeyImportLoaded(_)
            | Message::KeyImportPassphrase(_)
            | Message::KeyImportNote(_)
            | Message::KeyImportSave) => self.update_key_import(m),
            Message::KeyCopyPublic(p) => {
                self.notice = Some(tr("공개 키를 복사했습니다. 서버의 ~/.ssh/authorized_keys 에 붙여 넣으세요.").into());
                iced::clipboard::write(p)
            }
            Message::KeyDeleteAsk(p) => {
                self.key_delete = Some(p);
                Task::none()
            }
            Message::KeyDelete(p) => {
                self.key_delete = None;
                let managed = self.keys.iter().any(|k| k.managed && k.path == p);
                if managed {
                    match crate::keys::delete(&p) {
                        Ok(()) => {
                            let _ = self.passwords.delete(&conn::passphrase_key(&p));
                        }
                        Err(e) => self.notice = Some(tf("키를 지우지 못했습니다: {0}", &[&e])),
                    }
                }
                self.refresh_keys();
                Task::none()
            }
            Message::SettingsClose => {
                self.close_settings();
                self.focus_terminal()
            }
            Message::SettingsSave => {
                self.save_settings();
                if self.settings_draft.is_none() { self.focus_terminal() } else { Task::none() }
            }
            m @ (Message::SettingsLanguage(_)
            | Message::SettingsFontSize(_)
            | Message::SettingsFontFamily(_)
            | Message::SettingsScheme(_)
            | Message::SettingsCursor(_)
            | Message::SettingsScrollback(_)
            | Message::SettingsAttachLines(_)
            | Message::SettingsScrollbackStep(_)
            | Message::SettingsAttachLinesStep(_)
            | Message::SettingsTermTab(_)
            | Message::SettingsOptionMeta(_)
            | Message::SettingsUpdateCheck(_)) => {
                self.update_settings(m);
                Task::none()
            }
            Message::WindowResized(size) => {
                if (size.width, size.height) != (self.settings.window.width, self.settings.window.height) {
                    self.settings.window = settings::WindowSize { width: size.width, height: size.height };
                    self.state_dirty = true;
                }
                Task::none()
            }
            Message::PersistState => {
                self.persist_settings();
                Task::none()
            }
            Message::WindowDrag => iced::window::latest().and_then(iced::window::drag),
            Message::WindowZoom => iced::window::latest().and_then(iced::window::toggle_maximize),
            Message::TunnelPanel => {
                self.tunnel_panel = !self.tunnel_panel;
                self.tunnel_form.error = None;
                if self.tunnel_panel { Task::none() } else { self.focus_terminal() }
            }
            Message::TunnelKind(k) => {
                let form = self.tunnel_form_mut();
                *form = TunnelForm { kind: k, persist: form.persist, ..TunnelForm::default() };
                Task::none()
            }
            Message::TunnelField(f, v) => {
                let form = self.tunnel_form_mut();
                match f {
                    TunnelField::RemoteHost => form.remote_host = v,
                    TunnelField::RemotePort => form.remote_port = v,
                    TunnelField::LocalPort => form.local_port = v,
                }
                form.error = None;
                Task::none()
            }
            Message::TunnelPreset(p) => {
                let form = self.tunnel_form_mut();
                if form.kind == 'R' {
                    form.local_port = p.to_string();
                } else {
                    form.remote_port = p.to_string();
                }
                form.error = None;
                Task::none()
            }
            Message::TunnelPersist(on) => {
                self.tunnel_form.persist = on;
                Task::none()
            }
            Message::TunnelAdd if self.editor.is_some() => {
                self.add_editor_tunnel();
                Task::none()
            }
            Message::TunnelAdd => self.add_tunnel(),
            Message::TunnelStarted(id, entry, result) => {
                if let (Some(tab), Some(r)) = (self.tabs.iter_mut().find(|t| t.id == id), result.take())
                    && let Some(e) = tab.tunnels.iter_mut().find(|e| e.id == entry && matches!(e.state, TunnelState::Starting))
                {
                    e.state = match r {
                        Ok(t) => TunnelState::Running(t),
                        Err(err) => TunnelState::Failed(err),
                    };
                }
                Task::none()
            }
            Message::TunnelStop(id, entry) => {
                let Some(e) = self.tunnel_mut(id, entry) else { return Task::none() };
                match std::mem::replace(&mut e.state, TunnelState::Stopped) {
                    TunnelState::Running(t) => Task::future(t.stop()).discard(),
                    _ => Task::none(),
                }
            }
            Message::TunnelStart(id, entry) => self.launch_tunnel(id, entry),
            Message::TunnelRemove(id, entry) => {
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
                let Some(i) = tab.tunnels.iter().position(|e| e.id == entry) else { return Task::none() };
                match tab.tunnels.remove(i).state {
                    TunnelState::Running(t) => Task::future(t.stop()).discard(),
                    _ => Task::none(),
                }
            }
            Message::TunnelCopy(text) => {
                self.notice = Some(tf("{0} 복사됨", &[&text]));
                iced::clipboard::write(text)
            }
            Message::TunnelOpen(port, https) => {
                // URL is built here from a port number only; nothing user-typed reaches the shell.
                let url = format!("{}://localhost:{port}", if https { "https" } else { "http" });
                if let Err(e) = open_url(&url) {
                    self.notice = Some(tf("브라우저를 열 수 없습니다: {0}", &[&e]));
                }
                Task::none()
            }
            Message::Tick => Task::none(),
            Message::About => {
                self.about = !self.about;
                self.about_check = None;
                if !self.about || self.update_busy {
                    return Task::none();
                }
                // Asked for by hand: runs even with the automatic check turned off.
                self.about_check = Some(AboutCheck::Checking);
                Task::perform(crate::update::check(), Message::UpdateChecked)
            }
            Message::HostEdit(a) => {
                self.host_menu = None;
                self.open_editor(Some(a))
            }
            Message::HostMenu(a) => {
                self.host_menu = a;
                Task::none()
            }
            Message::HostHover(a, inside) => {
                if inside {
                    if self.host_hover.as_deref() != Some(a.as_str()) {
                        self.host_hover_since = Some(std::time::Instant::now());
                    }
                    self.host_hover = Some(a);
                } else if self.host_hover.as_deref() == Some(a.as_str()) {
                    // Only this row's own exit clears it: the next row's enter may come first.
                    self.host_hover = None;
                }
                Task::none()
            }
            Message::HostMenuDelete(a) => {
                self.host_menu = None;
                self.delete_confirm = self.host_store.get(&a).is_some().then_some(a);
                Task::none()
            }
            Message::HostDeleteConfirmed(a) => {
                self.delete_confirm = None;
                self.delete_host(&a)
            }
            Message::HostDeleteCancel => {
                self.delete_confirm = None;
                Task::none()
            }
            Message::HostView => {
                self.host_view = !self.host_view;
                if self.host_view { Task::none() } else { self.focus_terminal() }
            }
            Message::HostConnect(a) => self.connect_alias(&a),
            Message::HostNewIn(group) => {
                let t = self.open_editor(None);
                if let Some(ed) = &mut self.editor {
                    ed.def.group = group;
                }
                t
            }
            Message::HostFilter(f) => {
                self.host_filter = f;
                Task::none()
            }
            m @ (Message::HostEditorClose
            | Message::HostField(..)
            | Message::HostEnv(_)
            | Message::HostForwardRemove(_)
            | Message::HostJumpPick(..)
            | Message::HostJumpAdd(_)
            | Message::HostJumpRemove(_)
            | Message::HostSave(_)
            | Message::HostTab(_)
            | Message::HostGroupPick(_)
            | Message::HostForgetPassword
            | Message::HostDeleteAsk
            | Message::HostDelete) => self.update_editor(m),
            m => self.update_ai(m),
        }
    }

    fn open_editor(&mut self, alias: Option<String>) -> Task<Message> {
        self.palette = None;
        self.refresh_keys();
        let external = alias.as_deref().and_then(|a| self.user_config_entry(a));
        let def = match &alias {
            Some(a) => self.host_store.get(a).cloned().unwrap_or(HostDef { alias: a.clone(), ..HostDef::default() }),
            None => HostDef::default(),
        };
        let port = def.port.map(|p| p.to_string()).unwrap_or_default();
        let jumps = split_jumps(def.proxy_jump.as_deref());
        let saved_password =
            alias.as_deref().and_then(|a| self.password_key_of(a)).filter(|k| self.passwords.get(k).is_some());
        self.editor = Some(HostEditor {
            original: alias,
            def,
            external,
            port,
            tunnel: TunnelForm::default(),
            tab: HostTab::default(),
            jumps,
            error: None,
            password: Zeroizing::default(),
            saved_password,
            forget_password: false,
            confirm_delete: false,
        });
        Task::none()
    }

    fn update_editor(&mut self, m: Message) -> Task<Message> {
        let Some(ed) = &mut self.editor else { return Task::none() };
        let opt = |v: String| (!v.trim().is_empty()).then(|| v.trim().to_string());
        match m {
            Message::HostEditorClose => self.editor = None,
            Message::HostEnv(e) => ed.def.env = e,
            Message::HostField(f, v) => match f {
                HostField::Name => ed.def.name = (!v.trim().is_empty()).then_some(v),
                HostField::Group => ed.def.group = (!v.trim().is_empty()).then_some(v),
                HostField::HostName => ed.def.hostname = opt(v),
                HostField::User => ed.def.user = opt(v),
                HostField::Port => ed.port = v,
                HostField::Identity => ed.def.identity_file = opt(v),
                HostField::Password => ed.password = Zeroizing::new(v),
            },
            Message::HostForgetPassword => {
                ed.forget_password = true;
                ed.password = Zeroizing::default();
            }
            Message::HostGroupPick(g) => ed.def.group = Some(g),
            Message::HostTab(t) => ed.tab = t,
            Message::HostForwardRemove(i) if i < ed.def.forwards.len() => {
                ed.def.forwards.remove(i);
            }
            Message::HostJumpPick(i, alias) if i <= ed.jumps.len() => {
                if i == ed.jumps.len() {
                    ed.jumps.push(alias);
                } else {
                    ed.jumps[i] = alias;
                }
                ed.sync_jumps();
            }
            Message::HostJumpAdd(i) if i < ed.jumps.len() => ed.jumps.insert(i + 1, String::new()),
            Message::HostJumpRemove(i) if i < ed.jumps.len() => {
                ed.jumps.remove(i);
                ed.sync_jumps();
            }
            Message::HostDeleteAsk => ed.confirm_delete = true,
            Message::HostDelete => {
                if let Some(a) = ed.original.clone() {
                    self.editor = None;
                    return self.delete_host(&a);
                }
            }
            Message::HostSave(connect) => return self.save_editor(connect),
            _ => {}
        }
        Task::none()
    }

    /// Removes a saved server, and its password once no other server uses it.
    fn delete_host(&mut self, alias: &str) -> Task<Message> {
        let key = self.password_key_of(alias);
        self.host_store.remove(alias);
        let task = self.persist_hosts(None);
        if let Some(k) = key {
            self.drop_password_if_unused(&k);
        }
        task
    }

    fn save_editor(&mut self, connect: bool) -> Task<Message> {
        let Some(mut ed) = self.editor.take() else { return Task::none() };
        match self.validated_def(&mut ed) {
            Ok(def) => {
                let alias = def.alias.clone();
                self.host_store.upsert(ed.original.as_deref(), def);
                // Before persist_hosts: "save and connect" must see the new password.
                self.rebuild_config();
                self.store_password(&ed, &alias);
                // Retag open tabs of this host.
                let env = self.host_store.env_of(&alias);
                let display = self.display_of(&alias);
                for t in self.tabs.iter_mut().filter(|t| t.name == alias || t.name == display) {
                    t.env = env;
                }
                self.persist_hosts(connect.then_some(alias))
            }
            Err(e) => {
                ed.error = Some(e);
                self.editor = Some(ed);
                Task::none()
            }
        }
    }

    /// Keychain account of the password for `alias` (its target server).
    fn password_key_of(&self, alias: &str) -> Option<String> {
        self.config.resolve(alias, &self.user).ok()?.last().map(conn::password_key)
    }

    /// Apply the editor's password changes for the (already saved) `alias`.
    /// A changed address/user/port moves the saved password along.
    fn store_password(&mut self, ed: &HostEditor, alias: &str) {
        let new_key = self.password_key_of(alias);
        let old_key = ed.saved_password.as_deref();
        let result = match (&new_key, old_key) {
            _ if ed.forget_password && ed.password.is_empty() => old_key.map_or(Ok(()), |k| self.passwords.delete(k)),
            (Some(new), _) if !ed.password.is_empty() => self.passwords.set(new, &ed.password),
            (Some(new), Some(old)) if new != old => match self.passwords.get(old) {
                Some(pw) => self.passwords.set(new, &pw),
                None => Ok(()),
            },
            (None, _) if !ed.password.is_empty() => Err(tr("서버 주소를 확인할 수 없습니다").into()),
            _ => Ok(()),
        };
        match result {
            Ok(()) => {
                if let Some(old) = old_key
                    && Some(old) != new_key.as_deref()
                {
                    self.drop_password_if_unused(old);
                }
            }
            Err(e) => self.notice = Some(tf("비밀번호를 키체인에 저장하지 못했습니다: {0}", &[&e])),
        }
    }

    /// Delete a saved password no remaining server points to.
    fn drop_password_if_unused(&mut self, key: &str) {
        let in_use = self.hosts.iter().any(|h| self.password_key_of(&h.alias).as_deref() == Some(key));
        if !in_use && let Err(e) = self.passwords.delete(key) {
            self.notice = Some(tf("키체인에서 비밀번호를 지우지 못했습니다: {0}", &[&e]));
        }
    }

    fn validated_def(&self, ed: &mut HostEditor) -> Result<HostDef, String> {
        let mut def = ed.def.clone();
        def.name = def.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
        def.group = def.group.map(|g| g.trim().to_string()).filter(|g| !g.is_empty());
        if ed.external.is_some() {
            // ~/.ssh/config host: only the tag, name and group are ours.
            def = HostDef { alias: def.alias, env: def.env, name: def.name, group: def.group, ..HostDef::default() };
        } else {
            if def.alias.is_empty() {
                def.alias = self.unique_alias(def.name.as_deref().or(def.hostname.as_deref()).unwrap_or(""), ed.original.as_deref());
            }
            def.port = match ed.port.trim() {
                "" => None,
                p => Some(p.parse::<u16>().map_err(|_| tr("포트는 1–65535 사이의 숫자로 입력하세요").to_string())?),
            };
            if def.hostname.is_none() {
                return Err(tr("주소를 입력하세요").into());
            }
        }
        def.validate()?;
        Ok(def)
    }

    /// Slug of `base`, made unique among known aliases (`name`, `name-2`, …).
    fn unique_alias(&self, base: &str, original: Option<&str>) -> String {
        let slug = slugify(base);
        let slug = if slug.is_empty() { "host".to_string() } else { slug };
        let taken = |a: &str| Some(a) != original && (self.config.aliases().iter().any(|x| x == a) || self.host_store.get(a).is_some());
        (1..).map(|n| if n == 1 { slug.clone() } else { format!("{slug}-{n}") }).find(|a| !taken(a)).expect("unbounded")
    }

    fn persist_hosts(&mut self, connect: Option<String>) -> Task<Message> {
        match &self.hosts_path {
            Some(p) => {
                if let Err(e) = self.host_store.save(p) {
                    self.notice = Some(tf("hosts.toml 저장 실패: {0}", &[&e]));
                }
            }
            None => self.notice = Some(tr("HOME 폴더를 찾을 수 없어 서버를 저장하지 못했습니다").into()),
        }
        self.rebuild_config();
        match connect {
            Some(a) => self.connect_alias(&a),
            None => Task::none(),
        }
    }

    fn tunnel_mut(&mut self, tab: TabId, entry: u64) -> Option<&mut TunnelEntry> {
        self.tabs.iter_mut().find(|t| t.id == tab)?.tunnels.iter_mut().find(|e| e.id == entry)
    }

    /// Add a tunnel entry and start it.
    fn start_tunnel(&mut self, id: TabId, spec: ForwardSpec, auto_port: bool) -> Task<Message> {
        self.tunnel_seq += 1;
        let entry = self.tunnel_seq;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        tab.tunnels.push(TunnelEntry { id: entry, spec, auto_port, state: TunnelState::Stopped });
        self.launch_tunnel(id, entry)
    }

    /// (Re)start an existing entry; a busy auto port falls back to a free one.
    fn launch_tunnel(&mut self, id: TabId, entry: u64) -> Task<Message> {
        let Some(conn) = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.conn.clone()) else { return Task::none() };
        let Some(e) = self.tunnel_mut(id, entry) else { return Task::none() };
        if matches!(e.state, TunnelState::Running(_) | TunnelState::Starting) {
            return Task::none();
        }
        e.state = TunnelState::Starting;
        let (spec, auto) = (e.spec.clone(), e.auto_port);
        Task::perform(
            async move {
                let r = if auto { conn.start_forward_auto(spec).await } else { conn.start_forward(spec).await };
                r.map_err(|e| e.to_string())
            },
            move |r| Message::TunnelStarted(id, entry, Once::new(r)),
        )
    }

    /// Whether the active tab's host can store tunnels (CoShell-defined hosts only).
    pub fn can_persist_tunnels(&self) -> bool {
        self.active_tab()
            .and_then(|t| t.alias.as_deref())
            .and_then(|a| self.host_store.get(a))
            .is_some_and(HostDef::is_definition)
    }

    /// The server editor (a modal) has its own tunnel form; otherwise it is the popover's.
    fn tunnel_form_mut(&mut self) -> &mut TunnelForm {
        match &mut self.editor {
            Some(ed) => &mut ed.tunnel,
            None => &mut self.tunnel_form,
        }
    }

    /// Adds the editor's tunnel form to the host's auto-tunnels.
    fn add_editor_tunnel(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        match form_spec(&ed.tunnel) {
            Ok((spec, _)) => {
                let f = forward_string(&spec);
                if !ed.def.forwards.contains(&f) {
                    ed.def.forwards.push(f);
                }
                ed.tunnel = TunnelForm { kind: ed.tunnel.kind, ..TunnelForm::default() };
            }
            Err(e) => ed.tunnel.error = Some(e),
        }
    }

    /// Agent mode: the reply that just ended asked for a read-only command. Run it in the
    /// user's terminal (they watch it) and read the result off the screen for the model.
    fn agent_step(&mut self, id: TabId) -> Task<Message> {
        if !self.settings.ai_agent {
            return Task::none();
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        if tab.chat.agent_steps() >= AGENT_MAX_STEPS {
            return Task::none();
        }
        let Some((index, turn)) = tab.chat.turns.iter().enumerate().next_back().filter(|(_, t)| t.role == Role::Assistant && !t.stopped) else {
            return Task::none();
        };
        let first = assist::segments(&turn.text).into_iter().find_map(|seg| match seg {
            assist::Segment::Code { lang, code, closed: true } if assist::is_shell(&lang) => Some(assist::command_text(&code)),
            _ => None,
        });
        match first.filter(|c| assist::auto_runnable(c)) {
            Some(cmd) => self.run_in_terminal(id, index, cmd, false),
            None => Task::none(),
        }
    }

    /// Type `cmd` into the tab's terminal and watch it until the prompt is back. The command
    /// is recorded on turn `index`, where it replaces its ▶ card with a progress line.
    fn run_in_terminal(&mut self, id: TabId, index: usize, cmd: String, manual: bool) -> Task<Message> {
        let Some(Tab { phase: Phase::Live(s), exited: false, chat, metas, .. }) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return Task::none();
        };
        if chat.is_streaming() || index >= chat.turns.len() {
            return Task::none(); // one at a time: the terminal is busy
        }
        let term = s.term().clone();
        let prompt = coshell_term::logical_lines(&term, 4).pop().unwrap_or_default();
        let bracketed = term.lock().mode().contains(coshell_term::alacritty_terminal::term::TermMode::BRACKETED_PASTE);
        let Some(bytes) = assist::run_bytes(&cmd, bracketed) else { return Task::none() };
        metas.push(crate::blocks::Meta::new(&cmd, crate::blocks::Source::Ai));
        let execs = &mut chat.turns[index].execs;
        let exec = |state, sent| Exec { cmd: cmd.clone(), state, sent, open: false, manual };
        if !assist::looks_like_prompt(&prompt) {
            if manual {
                // The user asked for it: type it, even if this prompt is not one we can read.
                s.write(&bytes);
                execs.push(exec(ExecState::Typed, true));
            } else {
                // Never type into a running program or over a half-typed line on its own.
                execs.push(Exec { open: true, ..exec(ExecState::Failed(tr("터미널이 다른 작업 중이라 실행하지 못했어요").into()), true) });
            }
            return Task::none();
        }
        s.write(&bytes);
        execs.push(exec(ExecState::Running, false));
        let (task, handle) = Task::perform(watch_screen(term, prompt, cmd), move |r| Message::AgentDone(id, r)).abortable();
        chat.streaming = Some(handle);
        task
    }

    /// Result is in: show it, and pass it on in agent mode (production waits for a click).
    fn agent_done(&mut self, id: TabId, r: Result<ScreenRun, String>) -> Task<Message> {
        let agent = self.settings.ai_agent;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        let prod = tab.env == Env::Prod;
        tab.chat.streaming = None;
        let Some(exec) = tab.chat.turns.iter_mut().rev().flat_map(|t| t.execs.iter_mut().rev()).find(|e| e.state == ExecState::Running) else {
            return Task::none();
        };
        exec.state = match r {
            Ok(run) => {
                let mut text = assist::clean_output(run.text.as_bytes(), false);
                if !run.finished {
                    text.push_str(&tf("\n… ({0}초가 지나도 아직 실행 중)", &[&AGENT_TIMEOUT.as_secs()]));
                }
                let (output, secrets) = coshell_ai::redact::mask(&text);
                ExecState::Done { output, exit: None, secrets }
            }
            Err(e) => ExecState::Failed(e),
        };
        if !agent {
            exec.sent = true; // manual mode: the result is shown, not sent
            return Task::none();
        }
        if prod { Task::none() } else { self.agent_send(id) }
    }

    /// Feed the last command result to the model and let it continue.
    fn agent_send(&mut self, id: TabId) -> Task<Message> {
        let agent = self.settings.ai_agent;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        let target = crate::ui_ai::target_label(tab);
        let chat = &mut tab.chat;
        if chat.is_streaming() {
            return Task::none();
        }
        let Some(exec) = chat
            .turns
            .iter_mut()
            .rev()
            .flat_map(|t| t.execs.iter_mut().rev())
            .find(|e| !e.sent && matches!(e.state, ExecState::Done { .. } | ExecState::Failed(_)))
        else {
            return Task::none();
        };
        exec.sent = true;
        let sent = match &exec.state {
            ExecState::Done { output, exit, .. } => assist::command_result(&exec.cmd, *exit, output),
            ExecState::Failed(e) => assist::command_result(&exec.cmd, None, &format!("[could not run: {e}]")),
            ExecState::Running | ExecState::Typed => unreachable!("filtered above"),
        };
        chat.turns.push(Turn {
            role: Role::User,
            text: String::new(),
            sent,
            attachment: None,
            stopped: false,
            execs: Vec::new(),
            hidden: true,
        });
        self.ai.retry(id, chat, &target, agent)
    }

    fn add_tunnel(&mut self) -> Task<Message> {
        let Some(id) = self.active.filter(|_| self.active_tab().is_some_and(|t| t.conn.is_some())) else {
            self.tunnel_form.error = Some(tr("연결된 SSH 세션이 없습니다").into());
            return Task::none();
        };
        let (spec, auto) = match form_spec(&self.tunnel_form) {
            Ok(x) => x,
            Err(e) => {
                self.tunnel_form.error = Some(e);
                return Task::none();
            }
        };
        let persist = self.tunnel_form.persist && self.can_persist_tunnels();
        self.tunnel_form = TunnelForm { kind: self.tunnel_form.kind, persist: self.tunnel_form.persist, ..TunnelForm::default() };
        let mut tasks = vec![self.start_tunnel(id, spec.clone(), auto)];
        if persist
            && let Some(alias) = self.active_tab().and_then(|t| t.alias.clone())
            && let Some(mut def) = self.host_store.get(&alias).cloned()
        {
            let f = forward_string(&spec);
            if !def.forwards.contains(&f) {
                def.forwards.push(f);
                self.host_store.upsert(Some(&alias), def);
                tasks.push(self.persist_hosts(None));
            }
        }
        Task::batch(tasks)
    }

    fn on_shortcut(&mut self, s: Shortcut) -> Task<Message> {
        match s {
            Shortcut::Palette => self.update(Message::OpenPalette),
            Shortcut::NewLocal => self.new_local(),
            Shortcut::CloseTab => match self.active {
                Some(id) => self.update(Message::Close(id)),
                None => Task::none(),
            },
            Shortcut::FocusStep(back) => {
                // Only in forms: elsewhere Tab belongs to the shell or the text being typed.
                if !self.form_open() {
                    return Task::none();
                }
                if back { iced::widget::operation::focus_previous() } else { iced::widget::operation::focus_next() }
            }
            Shortcut::TabStep(d) => {
                let n = self.tabs.len() as i32;
                match self.active_index() {
                    Some(i) if n > 1 => {
                        let id = self.tabs[(i as i32 + d).rem_euclid(n) as usize].id;
                        self.active = Some(id);
                        self.rename = None;
                        self.focus_prompt()
                    }
                    _ => Task::none(),
                }
            }
            Shortcut::TabMove(d) => {
                if let Some(i) = self.active_index() {
                    let j = i as i32 + d;
                    if (0..self.tabs.len() as i32).contains(&j) {
                        self.tabs.swap(i, j as usize);
                    }
                }
                Task::none()
            }
            Shortcut::Escape if self.rename.is_some() => self.update(Message::TabRenameCancel),
            Shortcut::Find => {
                if self.live_session().is_none() || self.host_view {
                    return Task::none();
                }
                self.search.get_or_insert_default();
                self.term_focus = (self.term_focus.0 + 1, false);
                iced::widget::operation::focus(SEARCH_INPUT)
            }
            Shortcut::FindNext(forward) => self.update(Message::SearchNext(forward)),
            Shortcut::Zoom(step) => {
                self.settings.font_size = match step {
                    0 => settings::FONT_SIZE_DEFAULT,
                    n => (self.settings.font_size + f32::from(n)).clamp(settings::FONT_SIZE_MIN, settings::FONT_SIZE_MAX),
                };
                self.state_dirty = true;
                Task::none()
            }
            Shortcut::Settings => self.update(if self.settings_draft.is_some() { Message::SettingsClose } else { Message::SettingsOpen }),
            Shortcut::Escape if self.active_tab().is_some_and(|t| t.files.has_popup()) => match self.active {
                Some(id) => self.update(Message::Files(id, FilesMsg::Dismiss)),
                None => Task::none(),
            },
            Shortcut::Escape if self.host_menu.is_some() => self.update(Message::HostMenu(None)),
            Shortcut::Escape if self.delete_confirm.is_some() => self.update(Message::HostDeleteCancel),
            Shortcut::Escape if self.update_confirm => self.update(Message::UpdateCancel),
            Shortcut::Escape if self.key_import.is_some() => self.update(Message::KeyImportClose),
            Shortcut::Escape if self.snippet_editor.is_some() => self.update(Message::SnippetEditorClose),
            Shortcut::Escape if self.editor.is_some() => self.update(Message::HostEditorClose),
            Shortcut::Escape if self.settings_draft.is_some() => self.update(Message::SettingsClose),
            Shortcut::Escape if self.close_confirm.is_some() => self.update(Message::CloseCancel),
            Shortcut::Nth(n) => match self.tabs.get(n).map(|t| t.id) {
                Some(id) => self.update(Message::Activate(id)),
                None => Task::none(),
            },
            Shortcut::AiPanel => self.update(Message::AiToggle),
            Shortcut::Sidebar => self.update(Message::SidebarToggle),
            Shortcut::StatusBar => self.update(Message::StatusBarToggle),
            Shortcut::Servers => self.update(Message::HostView),
            Shortcut::Escape if self.host_view && !self.tabs.is_empty() && self.editor.is_none() && self.palette.is_none() => {
                self.update(Message::HostView)
            }
            Shortcut::Escape if self.about => self.update(Message::About),
            Shortcut::Escape if self.palette.is_some() => self.update(Message::ClosePalette),
            Shortcut::Escape if self.tunnel_panel => self.update(Message::TunnelPanel),
            Shortcut::Escape if self.attach_confirm.is_some() => self.update(Message::AttachCancel),
            Shortcut::Escape if self.search.is_some() && self.active_tab().is_none_or(|t| t.prompt.is_none()) => {
                self.update(Message::SearchClose)
            }
            Shortcut::Escape if self.ask.as_ref().is_some_and(|(id, _)| Some(*id) == self.active) => self.update(Message::AskCancel),
            Shortcut::Escape if self.run_input.as_ref().is_some_and(|(id, _)| Some(*id) == self.active) => self.update(Message::RunCancel),
            Shortcut::Escape => match self.active {
                Some(id) if self.active_tab().is_some_and(|t| t.prompt.is_some()) => self.update(Message::PromptCancel(id)),
                _ => Task::none(),
            },
            Shortcut::Up if self.palette.is_some() => self.update(Message::PaletteMove(-1)),
            Shortcut::Down if self.palette.is_some() => self.update(Message::PaletteMove(1)),
            Shortcut::Up | Shortcut::Down => Task::none(),
        }
    }

    fn close(&mut self, id: TabId) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        // Dropping the tab drops pending replies (→ reject) and the session (→ disconnect).
        self.tabs[i].chat.stop();
        self.tabs.remove(i);
        if self.active == Some(id) {
            self.active = self.tabs.get(i.min(self.tabs.len().saturating_sub(1))).map(|t| t.id);
            self.search = None;
        }
        if self.rename.as_ref().is_some_and(|(t, _)| *t == id) {
            self.rename = None;
        }
        if self.ask.as_ref().is_some_and(|(t, _)| *t == id) {
            self.ask = None;
        }
    }

    /// Put keyboard focus into the active tab's dialog, if any.
    fn focus_prompt(&self) -> Task<Message> {
        match self.active_tab().and_then(|t| t.prompt.as_ref()) {
            Some(Pending::Interactive { .. }) => iced::widget::operation::focus(prompt_input_id(0)),
            Some(Pending::HostKey { query, .. }) if query.kind != coshell_ssh::HostKeyKind::Unknown => {
                iced::widget::operation::focus(CONFIRM_INPUT)
            }
            _ => Task::none(),
        }
    }

    fn on_conn(&mut self, id: TabId, ev: ConnEvent) -> Task<Message> {
        let is_active = self.active == Some(id);
        let (scrollback, cursor) = (self.settings.scrollback, cursor_shape(self.settings.cursor));
        let Some(tab) = self.tab_mut(id) else { return Task::none() };
        match ev {
            ConnEvent::Progress(p) => {
                let set = |steps: &mut Vec<Step>, hop: usize, s: Step| {
                    if let Some(x) = steps.get_mut(hop) {
                        *x = s;
                    }
                };
                match p {
                    Progress::Connecting { hop } => set(&mut tab.steps, hop, Step::Connecting),
                    Progress::Authenticating { hop } => set(&mut tab.steps, hop, Step::Authenticating),
                    Progress::Authenticated { hop, latency } => set(&mut tab.steps, hop, Step::Done(latency)),
                    Progress::OpeningShell => {}
                }
                Task::none()
            }
            ConnEvent::HostKey(query, reply) => {
                if let Some(reply) = reply.take() {
                    tab.prompt = Some(Pending::HostKey { query, reply, confirm: String::new() });
                }
                if is_active { self.focus_prompt() } else { Task::none() }
            }
            ConnEvent::Interactive(query, reply) => {
                if let Some(reply) = reply.take() {
                    let answers = query.prompts.iter().map(|_| Zeroizing::new(String::new())).collect();
                    tab.prompt = Some(Pending::Interactive { query, reply, answers, save: false });
                }
                if is_active { self.focus_prompt() } else { Task::none() }
            }
            ConnEvent::Done(result) => {
                tab.prompt = None;
                let save = std::mem::take(&mut tab.save_passwords);
                match result.take() {
                    Some(Ok((transport, reader, conn))) => {
                        tab.route = conn.labels().to_vec();
                        tab.conn = Some(conn);
                        let session = Session::new(Arc::new(transport), reader, GridSize::DEFAULT);
                        session.configure(scrollback, cursor);
                        let (phase, task) = live(id, session);
                        tab.phase = phase;
                        tab.live_since = Some(std::time::Instant::now());
                        let forwards = tab.auto_forwards.clone();
                        // Only passwords that just worked are kept.
                        if let Some(e) = save.iter().find_map(|(key, pw)| self.passwords.set(key, pw).err()) {
                            self.notice = Some(tf("비밀번호를 키체인에 저장하지 못했습니다: {0}", &[&e]));
                        }
                        let first_stats = Task::done(Message::StatsTick);
                        Task::batch([task, first_stats].into_iter().chain(forwards.into_iter().map(|f| self.start_tunnel(id, f, false))))
                    }
                    Some(Err(e)) => {
                        tab.phase = Phase::Failed(e);
                        Task::none()
                    }
                    None => Task::none(),
                }
            }
        }
    }

    fn chat_mut(&mut self, id: TabId) -> Option<&mut Chat> {
        self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.chat)
    }

    fn update_ai(&mut self, message: Message) -> Task<Message> {
        match message {
            // ⌘L: the conversation over the active tab's terminal, opened or closed.
            Message::AiToggle => {
                let Some(id) = self.active else { return Task::none() };
                if self.ask.as_ref().is_some_and(|(t, _)| *t == id) { self.update(Message::AskCancel) } else { self.open_chat(id) }
            }
            Message::AiProfile(pid) => {
                if let Some(e) = self.ai.set_active(&pid) {
                    self.notice = Some(e);
                }
                Task::none()
            }
            Message::AiStop(id) => {
                if let Some(c) = self.chat_mut(id) {
                    c.stop();
                }
                Task::none()
            }
            Message::AiEvent(id, item) => {
                let mut finished = false;
                if let Some(c) = self.chat_mut(id) {
                    match item {
                        Ok(StreamEvent::Delta(t)) => {
                            if let Some(turn) = c.turns.last_mut().filter(|t| t.role == Role::Assistant) {
                                turn.text.push_str(&t);
                            }
                        }
                        Ok(StreamEvent::Done { stop_reason }) => {
                            c.streaming = None;
                            let cut = matches!(stop_reason.as_deref(), Some("max_tokens" | "length"));
                            if cut {
                                c.error = Some(tr("응답이 길이 제한에서 잘렸습니다").into());
                            }
                            finished = !cut;
                        }
                        Err(e) => {
                            c.streaming = None;
                            if c.turns.last().is_some_and(|t| t.role == Role::Assistant && t.text.is_empty()) {
                                c.turns.pop();
                            }
                            c.error = Some(e.to_string());
                        }
                    }
                }
                if finished { self.agent_step(id) } else { Task::none() }
            }
            Message::AiAttach(id) => {
                self.attach_output(id);
                self.open_chat(id)
            }
            Message::AiDetach(id) => {
                if let Some(c) = self.chat_mut(id) {
                    c.attachment = None;
                }
                Task::none()
            }
            Message::AiNewChat(id) => {
                if let Some(c) = self.chat_mut(id) {
                    c.stop();
                    *c = Chat::default();
                }
                self.open_chat(id)
            }
            Message::AiRetry(id) => {
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
                let target = crate::ui_ai::target_label(tab);
                self.ai.retry(id, &mut tab.chat, &target, self.settings.ai_agent)
            }
            Message::AiSuggest(id, text, attach) => {
                if attach {
                    self.attach_output(id);
                }
                if let Some(c) = self.chat_mut(id) {
                    c.draft = text_editor::Content::with_text(&text);
                }
                if self.attach_confirm.is_some() {
                    // Waiting for a look at the output first: the question waits in the chat's field.
                    self.ask = Some((id, format!("#{text}")));
                    self.ask_joined = false;
                    return Task::none();
                }
                self.ai_send(id)
            }
            Message::AttachConfirm => {
                let Some((id, a)) = self.attach_confirm.take() else { return Task::none() };
                if let Some(c) = self.chat_mut(id) {
                    c.attachment = Some(a);
                }
                self.open_chat(id)
            }
            Message::AttachCancel => {
                self.attach_confirm = None;
                Task::none()
            }
            Message::AiCopy(text) => iced::clipboard::write(text),
            Message::AgentDone(id, r) => self.agent_done(id, r),
            Message::AgentSend(id) => self.agent_send(id),
            Message::AgentToggle(id, i, j) => {
                if let Some(e) = self.chat_mut(id).and_then(|c| c.turns.get_mut(i)).and_then(|t| t.execs.get_mut(j)) {
                    e.open = !e.open;
                }
                Task::none()
            }
            Message::AiAutoRun => {
                self.settings.ai_agent = !self.settings.ai_agent;
                self.state_dirty = true;
                Task::none()
            }
            Message::AiRun(id, index, cmd) => {
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
                if assist::run_needs_confirm(&cmd, tab.env == Env::Prod && self.prod_guard) && tab.chat.run_confirm.as_deref() != Some(cmd.as_str()) {
                    tab.chat.run_confirm = Some(cmd);
                    return Task::none();
                }
                tab.chat.run_confirm = None;
                let run = self.run_in_terminal(id, index, cmd, true);
                Task::batch([run, self.focus_terminal()])
            }
            Message::AiSettingsOpen => {
                self.open_settings(SettingsTab::Ai);
                Task::none()
            }
            Message::AiSettingsSaveKey => {
                self.ai.save_key();
                Task::none()
            }
            Message::AiSettingsDeleteKey => {
                self.ai.delete_key();
                Task::none()
            }
            Message::AiSettingsAdd => {
                self.ai.add_profile();
                Task::none()
            }
            Message::AiSettingsRemove => {
                self.ai.remove_profile();
                Task::none()
            }
            Message::AiSettingsFetch(test_only) => self.ai.fetch_models(test_only),
            m => {
                // A save error is about the old input; editing clears it.
                if let Some(d) = &mut self.settings_draft {
                    d.error = None;
                }
                if let Some(s) = &mut self.ai.settings {
                    match m {
                        Message::AiSettingsSelect(i) if i < s.draft.profiles.len() => {
                            s.selected = i;
                            s.models.clear();
                            s.status = None;
                            s.key_input = zeroize::Zeroizing::new(String::new());
                            s.reload_adv();
                        }
                        Message::AiSettingsAdvanced => s.advanced_open = !s.advanced_open,
                        Message::AiSettingsAuth(a) => {
                            s.profile_mut().advanced.auth = a;
                            s.apply_adv();
                        }
                        Message::AiSettingsAdv(f, v) => {
                            let a = &mut s.profile_mut().advanced;
                            match f {
                                AdvField::ChatPath => a.chat_path = v,
                                AdvField::ModelsPath => a.models_path = v,
                                AdvField::AuthHeader => a.auth_header = v,
                                AdvField::AnthropicVersion => a.anthropic_version = v,
                                AdvField::MaxTokens => s.adv.max_tokens = v,
                                AdvField::Temperature => s.adv.temperature = v,
                            }
                            s.apply_adv();
                        }
                        Message::AiSettingsHeaders(act) => {
                            s.adv.headers.perform(act);
                            s.apply_adv();
                        }
                        Message::AiSettingsExtra(act) => {
                            s.adv.extra.perform(act);
                            s.apply_adv();
                        }
                        Message::AiSettingsName(v) => s.profile_mut().name = v,
                        Message::AiSettingsBase(v) => s.profile_mut().base_url = v,
                        Message::AiSettingsModel(v) => s.profile_mut().model = v,
                        Message::AiSettingsKey(v) => s.key_input = zeroize::Zeroizing::new(v),
                        Message::AiSettingsUse => s.draft.active = s.profile().id.clone(),
                        Message::AiSettingsFormat(f) => {
                            let p = s.profile_mut();
                            if p.base_url.trim().is_empty() || p.base_url == p.format.default_base() {
                                p.base_url = f.default_base().into();
                            }
                            p.format = f;
                            s.models.clear();
                        }
                        Message::AiModels(test_only, r) => {
                            s.busy = false;
                            s.status = Some(match r {
                                Ok(ids) if test_only => Ok(tf("연결됨 · 모델 {0}개", &[&ids.len()])),
                                Ok(ids) => {
                                    let n = ids.len();
                                    s.models = ids;
                                    Ok(tf("모델 {0}개를 불러왔습니다", &[&n]))
                                }
                                Err(e) => Err(e),
                            });
                        }
                        _ => {}
                    }
                }
                Task::none()
            }
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let live_stats = self.tunnel_panel
            && self.active_tab().is_some_and(|t| t.tunnels.iter().any(|e| matches!(e.state, TunnelState::Running(_))));
        let tick = if live_stats {
            iced::time::every(STATS_REFRESH).map(|_| Message::Tick)
        } else {
            Subscription::none()
        };
        let persist = if self.state_dirty {
            iced::time::every(PERSIST_DELAY).map(|_| Message::PersistState)
        } else {
            Subscription::none()
        };
        let notice = if self.notice.is_some() {
            iced::time::every(NOTICE_TTL).map(|_| Message::NoticeDismiss)
        } else {
            Subscription::none()
        };
        let resize = if self.resizing.is_some() { event::listen_with(on_divider_drag) } else { Subscription::none() };
        #[cfg(target_os = "macos")]
        let menu = Subscription::run(crate::menu::events);
        #[cfg(not(target_os = "macos"))]
        let menu = Subscription::none();
        let updates = if self.settings.update_check {
            iced::time::every(crate::update::CHECK_EVERY).map(|_| Message::UpdateCheck)
        } else {
            Subscription::none()
        };
        let stats = if self.tabs.iter().any(|t| matches!(t.phase, Phase::Live(_)) && !t.exited) {
            iced::time::every(crate::metrics::POLL_EVERY).map(|_| Message::StatsTick)
        } else {
            Subscription::none()
        };
        let blocks = if self.tabs.iter().any(|t| t.metas.last().is_some_and(|m| m.took.is_none())) {
            iced::time::every(BLOCK_TICK).map(|_| Message::BlockTick)
        } else {
            Subscription::none()
        };
        // The face shows on the tab bar's AI button and in the chat (any open tab).
        let blink = if self.active.is_some() {
            iced::time::every(BLINK_EVERY).map(|_| Message::FaceBlink)
        } else {
            Subscription::none()
        };
        let glance = if self.tabs.iter().any(|t| t.chat.is_streaming()) {
            iced::time::every(GLANCE_EVERY).map(|_| Message::FaceGlance)
        } else {
            Subscription::none()
        };
        // The chat sheet shows the active tab's conversation only.
        let chat_shown = self.ask.as_ref().is_some_and(|(id, _)| Some(*id) == self.active);
        let fold = if chat_shown && self.active_tab().is_some_and(|t| t.chat.is_streaming()) {
            iced::time::every(FOLD_TICK).map(|_| Message::FoldTick)
        } else {
            Subscription::none()
        };
        // Progress bars move while bytes do.
        let transfers = Subscription::batch(
            self.tabs.iter().filter(|t| t.files.running() > 0).map(|t| iced::time::every(TRANSFER_TICK).with(t.id).map(|(id, _)| Message::Files(id, FilesMsg::Tick))),
        );
        let edits = Subscription::batch(
            self.tabs.iter().filter(|t| !t.files.edits.is_empty()).map(|t| iced::time::every(EDIT_SCAN_EVERY).with(t.id).map(|(id, _)| Message::Files(id, FilesMsg::EditScan))),
        );
        let follow = match self.active_tab() {
            Some(t) if self.sidebar_tab == SidebarTab::Files && t.files.follow && t.files.link == crate::files::Link::Ready => {
                iced::time::every(FOLLOW_EVERY).with(t.id).map(|(id, _)| Message::Files(id, FilesMsg::FollowTick))
            }
            _ => Subscription::none(),
        };
        // The light is always alive: every frame while the conversation is on screen (or on
        // its way in or out), and at an easier pace for the small orbs the rest of the time.
        let leaving = self.chat_outro().is_some_and(|(id, _)| Some(id) == self.active);
        let wave = if chat_shown || self.chat_intro() < 1.0 || leaving {
            iced::window::frames().map(|_| Message::WaveTick)
        } else {
            iced::time::every(WAVE_TICK).map(|_| Message::WaveTick)
        };
        // Every frame while cards pop in or a command flies; while a card is lit its edge turns.
        let files_moving = self.settings.sidebar_open && self.sidebar_tab == SidebarTab::Files && self.active_tab().is_some_and(|t| t.files.animating());
        let servers = self.settings.sidebar_open && self.sidebar_tab == SidebarTab::Servers;
        let servers_moving = servers && (self.servers_intro().is_some() || self.group_fold.as_ref().is_some_and(|(g, ..)| self.group_folding(g).is_some()));
        // The bars glide to a new reading.
        let gliding = self.settings.sidebar_open && self.active_tab().is_some_and(|t| t.trend.glide() < 1.0);
        // A connected or connecting server's dot keeps pulsing while the list is on screen.
        let pulsing = servers && self.tabs.iter().any(|t| t.alias.is_some() && !t.exited && matches!(t.phase, Phase::Live(_) | Phase::Connecting));
        // Connecting: the route's light runs. Just ended: the banner slides in.
        let connecting = self.active_tab().is_some_and(|t| matches!(t.phase, Phase::Connecting));
        let ending = self.active_tab().and_then(|t| t.exited_at).is_some_and(|at| at.elapsed() < crate::ui::BANNER_IN);
        let motion = if self.aside_moving() || self.snippets_intro().is_some() || self.flight_progress().is_some() || files_moving || servers_moving || gliding || connecting || ending {
            iced::window::frames().map(|_| Message::Tick)
        } else if self.snippet_hover.is_some() || (servers && self.host_hover.is_some()) || pulsing {
            iced::time::every(SNIPPET_GLOW_TICK).map(|_| Message::Tick)
        } else {
            Subscription::none()
        };
        let starting = if self.settings.block_view && self.tabs.iter().any(|t| self.awaiting_prompt(t)) {
            iced::time::every(PROMPT_WAIT_TICK).map(|_| Message::Tick)
        } else {
            Subscription::none()
        };
        let branch = if self.settings.block_view && self.live_tab().is_some() { iced::time::every(crate::branch::EVERY).map(|_| Message::BranchTick) } else { Subscription::none() };
        // Coarse while the bar just stays; every frame while it fades.
        let scrollbar = match self.scrolled_at {
            Some(at) if at.elapsed() + SCROLLBAR_TICK >= SCROLLBAR_LINGER => iced::time::every(SCROLLBAR_FADE_TICK).map(|_| Message::ScrollbarTick),
            Some(_) => iced::time::every(SCROLLBAR_TICK).map(|_| Message::ScrollbarTick),
            None => Subscription::none(),
        };
        Subscription::batch([event::listen_with(on_event), tick, persist, notice, resize, menu, updates, stats, blocks, blink, glance, fold, transfers, edits, follow, scrollbar, branch, wave, starting, motion])
    }
}

fn live(id: TabId, mut session: Session) -> (Phase, Task<Message>) {
    let events = session.take_events().expect("fresh session has events");
    (Phase::Live(session), Task::run(events, move |e| Message::Term(id, e)))
}

/// Mouse events while the AI panel divider is held.
fn on_divider_drag(ev: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    match ev {
        Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::AiResizeTo(position.x)),
        Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => Some(Message::AiResizeEnd),
        _ => None,
    }
}

/// Global shortcuts. Sees captured events too (text inputs capture Escape).
fn on_event(ev: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    let (key, modifiers, physical_key) = match ev {
        Event::Window(window::Event::Resized(size)) => return Some(Message::WindowResized(size)),
        Event::Window(window::Event::FileDropped(path)) => return Some(Message::FileDropped(path)),
        Event::Window(window::Event::FileHovered(_)) => return Some(Message::FileDrag(true)),
        Event::Window(window::Event::FilesHoveredLeft) => return Some(Message::FileDrag(false)),
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, physical_key, .. }) => (key, modifiers, physical_key),
        _ => return None,
    };
    let s = if modifiers.command() && modifiers.shift() && matches!(key, keyboard::Key::Named(Named::ArrowLeft | Named::ArrowRight)) {
        Shortcut::TabMove(if key == keyboard::Key::Named(Named::ArrowLeft) { -1 } else { 1 })
    } else if modifiers.command() {
        match key.to_latin(physical_key)? {
            '{' => Shortcut::TabStep(-1),
            '}' => Shortcut::TabStep(1),
            '[' if modifiers.shift() => Shortcut::TabStep(-1),
            ']' if modifiers.shift() => Shortcut::TabStep(1),
            'k' => Shortcut::Palette,
            't' => Shortcut::NewLocal,
            'w' => Shortcut::CloseTab,
            'l' => Shortcut::AiPanel,
            'b' => Shortcut::Sidebar,
            'j' => Shortcut::StatusBar,
            'o' => Shortcut::Servers,
            'f' => Shortcut::Find,
            ',' => Shortcut::Settings,
            'g' => Shortcut::FindNext(modifiers.shift()),
            '=' | '+' => Shortcut::Zoom(1),
            '-' => Shortcut::Zoom(-1),
            '0' => Shortcut::Zoom(0),
            c @ '1'..='9' => Shortcut::Nth(c as usize - '1' as usize),
            _ => return None,
        }
    } else {
        match key {
            keyboard::Key::Named(Named::Escape) => Shortcut::Escape,
            keyboard::Key::Named(Named::Tab) => Shortcut::FocusStep(modifiers.shift()),
            keyboard::Key::Named(Named::ArrowUp) => Shortcut::Up,
            keyboard::Key::Named(Named::ArrowDown) => Shortcut::Down,
            _ => return None,
        }
    };
    Some(Message::Shortcut(s))
}

/// Open a URL in the default browser.
fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    // No shell on Windows: `cmd /C start` would interpret `&` in a URL.
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(url).spawn().map(|_| ())
}

/// A command the assistant typed into the user's terminal, as it appeared on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenRun {
    pub text: String,
    /// The shell came back to a prompt (otherwise it was still running at the time limit).
    pub finished: bool,
}

/// Watch the terminal until `cmd` (typed at `prompt`) is done: its output has stopped
/// changing and a prompt is back. Gives up at `AGENT_TIMEOUT` with what is on screen so far.
pub(crate) async fn watch_screen(term: coshell_term::SharedTerm, prompt: String, cmd: String) -> Result<ScreenRun, String> {
    let start = std::time::Instant::now();
    let mut last: Option<String> = None;
    loop {
        tokio::time::sleep(AGENT_POLL).await;
        let lines = coshell_term::logical_lines(&term, AGENT_WATCH_ROWS);
        match assist::screen_output(&lines, &prompt, &cmd) {
            // Same result twice in a row: it is not still printing.
            Some((text, true)) if last.as_deref() == Some(text.as_str()) => return Ok(ScreenRun { text, finished: true }),
            Some((text, true)) => last = Some(text),
            Some((text, false)) if start.elapsed() >= AGENT_TIMEOUT => return Ok(ScreenRun { text, finished: false }),
            None if start.elapsed() >= AGENT_TIMEOUT => return Err(tr("터미널에서 명령을 찾지 못했습니다").into()),
            _ => last = None,
        }
    }
}
