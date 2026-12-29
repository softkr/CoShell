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
pub const SERVERS_SEARCH_INPUT: &str = "servers-search";
pub const FONT_SEARCH_INPUT: &str = "font-search";
pub const FONT_LIST: &str = "font-list";
pub const SIDEBAR_SEARCH_INPUT: &str = "sidebar-search";
/// Two clicks on the active tab within this time start a rename.
const TAB_DOUBLE_CLICK: Duration = Duration::from_millis(400);
const TAB_NAME_MAX_CHARS: usize = 40;
/// Notices dismiss themselves after this long.
const NOTICE_TTL: Duration = Duration::from_secs(10);
/// Terminal width kept when the AI panel is dragged wider.
const TERMINAL_MIN_W: f32 = 320.0;
/// Remembered state (window size, zoom, panel) is written this long after it last changed.
const PERSIST_DELAY: Duration = Duration::from_secs(2);
/// How often running block commands are checked for being done.
const STATS_STEP: Duration = Duration::from_millis(40);
const BLOCK_TICK: Duration = Duration::from_millis(100);
/// How often transfer progress is redrawn.
const TRANSFER_TICK: Duration = Duration::from_millis(150);
/// How often files open in a local editor are checked for saves.
const EDIT_SCAN_EVERY: Duration = Duration::from_secs(2);
/// How often the file panel looks at the terminal's folder while following it.
const FOLLOW_EVERY: Duration = Duration::from_secs(1);
/// How often the dots after "working" are counted (a timer: it must run on its own, whether
/// or not anything else makes the window redraw). A dot is added every 450 ms.
const FOLD_TICK: Duration = Duration::from_millis(150);
/// How long a scrollbar stays after its area last moved, how often that is checked,
/// and how long it then takes to fade away (one step per frame).
const SCROLLBAR_LINGER: Duration = Duration::from_millis(900);
const SCROLLBAR_TICK: Duration = Duration::from_millis(100);
const SCROLLBAR_FADE: Duration = Duration::from_millis(350);
const SCROLLBAR_FADE_TICK: Duration = Duration::from_millis(16);
/// A longer pause between ticks means the work stopped: count the dots from one again.
const FOLD_RESTART: Duration = Duration::from_millis(600);

/// How long a new shell has to show a prompt the block view recognises before the raw
/// terminal is shown instead.
const PROMPT_WAIT: Duration = Duration::from_secs(5);
/// How often the arc round a connecting server's dot moves.
const LINK_ARC_TICK: Duration = Duration::from_millis(33);
/// How often to look again while waiting for it (so the raw terminal comes on time).
const PROMPT_WAIT_TICK: Duration = Duration::from_millis(250);

mod assistant;
mod backup;
mod host_editor;
mod prefs;
mod sync;
mod tunnels;

pub use assistant::ScreenRun;
pub use backup::{BackupPage, Summary};
#[cfg(test)]
pub(crate) use backup::without_open_tunnels;
pub use sync::{Sync, SyncPage};
#[cfg(test)]
pub(crate) use assistant::watch_screen;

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
    /// A `#` was typed or pasted on the line being written, so the line can be a question.
    hash_typed: bool,
    /// Started after every successful connect (from ~/.ssh/config).
    auto_forwards: Vec<ForwardSpec>,
    /// What to reconnect to (SSH only).
    spec: Option<(Vec<HostSpec>, ConnectOptions)>,
    /// Passwords the user asked to save: written to the keychain only once
    /// the connection succeeds. (keychain account, password)
    pub(crate) save_passwords: Vec<(String, Zeroizing<String>)>,
    /// Commands seen starting here (who ran them, when, how long): shown on the blocks.
    pub metas: Vec<crate::blocks::Meta>,
    /// The number the next command gets (`Meta::seq`); it never goes back, even when `metas` is cleared.
    pub next_seq: u64,
    /// Full allow: the assistant runs changing and destructive commands here by itself, on any
    /// server. Never saved (`CoShell::agent_mode`).
    pub full_allow: bool,
    /// `next_seq` when the terminal was last cleared from the app: talk from before stays off screen.
    pub cleared_seq: u64,
    /// How this session's prompt looks, once one has been seen.
    pub sig: Option<crate::blocks::Sig>,
    /// When the shell started (or the connection came up), while it is live.
    pub live_since: Option<std::time::Instant>,
    /// The server is being watched: its readings come in by themselves (`metrics::watch`).
    /// The watch holds the connection, so it ends with the tab or when the connection is let go.
    pub watch: Option<iced::task::Handle>,
    /// When the session ended (its banner slides in from then; how long it lasted).
    pub exited_at: Option<std::time::Instant>,
    /// Live resource figures (CPU, memory, disk) and the server's OS, polled while connected.
    pub stats: Option<crate::metrics::Stats>,
    /// The latest reading, which `stats` is on its way to, and when it came.
    pub reading: Option<(crate::metrics::Stats, std::time::Instant)>,
    /// Remote files (SFTP), opened when the file panel is first shown for this tab.
    pub files: crate::files::Files,
    /// The git branch of the folder the prompt is in, for the prompt's segments.
    pub git: crate::branch::State,
}

impl Tab {
    /// How long a server has been silent, once that is longer than it should be.
    pub fn silent_for(&self) -> Option<Duration> {
        let (_, at) = self.reading.as_ref().filter(|_| !self.is_local() && self.watch.is_some() && !self.exited)?;
        Some(at.elapsed()).filter(|d| *d > crate::metrics::SILENCE)
    }

    /// Note a command starting here; returns its number.
    pub fn push_meta(&mut self, cmd: &str, source: crate::blocks::Source) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.metas.push(crate::blocks::Meta { seq, ..crate::blocks::Meta::new(cmd, source) });
        seq
    }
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
    /// The list of fonts, while it is open: what is typed to find one.
    pub fonts: Option<String>,
    pub error: Option<String>,
}

/// Pages of the settings dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    General,
    Shortcuts,
    Terminal,
    Backup,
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

/// Something floating over the window; see [`CoShell::overlay`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    Update,
    About,
    Palette,
    FilesConfirm,
    FullAllow,
    DeleteHost,
    CloseTab,
    Prompt,
    Attach,
    Editor,
    KeyImport,
    Settings,
    Tunnels,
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
    /// The settings' backup page.
    pub backup: BackupPage,
    /// Counts its visits: results asked for on an earlier one are not for this one.
    pub backup_seq: u64,
    /// Keeping in step with the user's other computers.
    pub sync: Sync,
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
    /// Which of the servers found Enter opens (↑ and ↓ move it).
    pub host_pick: usize,
    /// Prod output waiting for the user's OK before it can go to the AI.
    pub attach_confirm: Option<(TabId, Attachment)>,
    pub settings: Settings,
    pub(crate) settings_path: Option<PathBuf>,
    pub settings_draft: Option<SettingsDraft>,
    /// Remembered state changed since the last write.
    pub(crate) state_dirty: bool,
    pub search: Option<Search>,
    /// Connected SSH tab waiting for "close it?" confirmation.
    pub close_confirm: Option<TabId>,
    /// Tab waiting for "turn full allow on?" confirmation.
    pub full_confirm: Option<TabId>,
    /// The status bar picker whose drop-down menu is open.
    pub pick_menu: Option<AiPick>,
    /// Sidebar host whose right-click menu is open.
    pub host_menu: Option<String>,
    /// Sidebar host under the pointer: shows its connect / disconnect icon.
    pub host_hover: Option<String>,
    /// Host waiting for "delete it?" confirmation (asked from its right-click menu).
    pub delete_confirm: Option<String>,
    /// Tab being renamed and the text typed so far.
    pub rename: Option<(TabId, String)>,
    last_tab_click: Option<(TabId, std::time::Instant)>,
    /// The sidebar's divider is being dragged.
    resizing: bool,
    /// Left sidebar: servers or files.
    pub sidebar_tab: SidebarTab,
    /// Collapsed server groups in the sidebar.
    pub collapsed_groups: Vec<String>,
    /// Block under the pointer in the block view.
    pub block_hover: Option<usize>,
    /// When the side panel's list last made its entrance (a panel opened, the search changed).
    pub panel_shown: Option<std::time::Instant>,
    /// The panel and search last shown; none while the side panel is closed.
    panel_seen: Option<(SidebarTab, String)>,
    /// A server group folding open (true) or shut, and since when.
    pub group_fold: Option<(String, bool, std::time::Instant)>,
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
    /// Seconds into the chat's fold cycle ([`crate::ui_ai::CYCLE_SECS`]), and when it began / last moved.
    pub fold: f32,
    /// When the shell was last typed to: the prompt dock's caret stays lit for a moment after.
    pub typed_at: std::time::Instant,
    fold_clock: Option<(std::time::Instant, std::time::Instant)>,
    /// When a scroll area last moved, while its scrollbar is showing.
    scrolled_at: Option<std::time::Instant>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SidebarTab {
    #[default]
    Servers,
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

/// The status bar's pickers whose drop-down menu is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiPick {
    /// How much the assistant may do by itself.
    Mode,
    /// Which profile answers.
    Profile,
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
    DividerDragStart,
    /// Cursor x while dragging the sidebar's divider.
    DividerDragTo(f32),
    DividerDragEnd,
    /// Show / hide the left sidebar.
    SidebarToggle,
    /// Settings, on the SSH keys page.
    SettingsKeys,
    /// Show / hide the status bar.
    StatusBarToggle,
    SidebarTab(SidebarTab),
    /// Fold / unfold a server group in the sidebar.
    GroupToggle(String),
    /// Type a command into the active terminal without running it.
    TermInsert(String),
    /// Clear the active terminal screen (Ctrl+L).
    TermClear,
    /// Ask the AI for a quick health check of the active session.
    AiDiagnose,
    /// Turn the production safety lock on / off.
    ProdGuard,
    /// Cancel a pending "click again to run".
    AiRunCancel(TabId),
    /// Poll the active session's resource figures.
    StatsTick,
    StatsStep,
    Stats(TabId, Result<crate::metrics::Stats, String>),
    /// Check whether running block commands are back at a prompt.
    BlockTick,
    /// The prompt dock's caret turns on or off (only a redraw).
    CaretBlink,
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
    BackupMake,
    BackupPassword(String),
    BackupAgain(String),
    /// Choose where to, then write the backup.
    BackupSave,
    /// Written (what is in it), or no place chosen.
    BackupSaved(u64, Result<Option<Summary>, String>),
    BackupPick,
    BackupPicked(u64, Option<PathBuf>),
    BackupOpen,
    BackupOpened(u64, Result<Arc<crate::backup::Payload>, String>),
    /// Restore the tunnels that let others in too.
    BackupTunnels(bool),
    BackupApply,
    /// Secrets are restored: the backup with this computer's key paths, and what failed.
    BackupApplied(u64, Result<(Arc<crate::backup::Payload>, Vec<String>), String>),
    BackupCancel,
    /// Choose the folder to share through.
    SyncTurnOn,
    SyncFolder(Option<PathBuf>),
    SyncCode(String),
    SyncJoin,
    SyncChecked(u64, Result<(), String>),
    SyncCancel,
    SyncCopyCode,
    SyncOff,
    /// Exchange now, whether or not anything seems to have changed.
    SyncNow,
    SyncTick,
    SyncLooked(Result<crate::sync::Print, String>),
    SyncPlanned(Result<Arc<crate::sync::Plan>, String>),
    SyncDone(Result<(), String>),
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
    SettingsFonts,
    SettingsFontQuery(String),
    SettingsFontDone,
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
    HostPick,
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
    /// Open the `#` question dock on the active tab, or put it away (⌘L).
    AskToggle,
    About,
    AiProfile(String),
    /// A status bar picker's drop-down menu opened (`Some`) or dismissed.
    AiPickMenu(Option<AiPick>),
    AiStop(TabId),
    AiEvent(TabId, Result<StreamEvent, AiError>),
    AiAttach(TabId),
    AiDetach(TabId),
    AiNewChat(TabId),
    AiRetry(TabId),
    AiSuggest(TabId, String),
    AiCopy(String),
    /// ▶ on a command card: type the command and press Enter (risky ones need a second click): (tab, turn index, command).
    AiRun(TabId, usize, String),
    /// Pick how much the assistant may do by itself (full allow asks first, and is this tab's only).
    AiMode(TabId, assist::Agent),
    FullAllowConfirm,
    FullAllowCancel,
    /// A command the assistant ran in the background finished.
    AgentDone(TabId, Result<ScreenRun, String>),
    /// Show / hide a command's output in the chat (tab, turn index, run index).
    AgentToggle(TabId, usize, usize),
    AiSettingsOpen,
    AiSettingsSelect(usize),
    AiSettingsName(String),
    AiSettingsFormat(Format),
    AiSettingsBase(String),
    AiSettingsModel(String),
    /// Back from the loaded list to a field the model id is typed in.
    AiSettingsTypeModel,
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shortcut {
    Palette,
    NewLocal,
    CloseTab,
    Nth(usize),
    /// The `#` question dock (⌘L).
    Ask,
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
        let mut warnings: Vec<String> = prefs_warning.clone().into_iter().collect();
        let user_config = match std::fs::read_to_string(home.join(".ssh").join("config")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                warnings.push(tf("~/.ssh/config 읽기 실패: {0}", &[&e]));
                String::new()
            }
        };
        // Of the files kept in step, those that could not be read.
        let mut unreadable = prefs_warning.clone();
        let hosts_path = HostStore::default_path();
        let store = match hosts_path.as_deref().map(HostStore::load) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                let e = tf("hosts.toml 읽기 실패: {0}", &[&e]);
                unreadable.get_or_insert(e.clone());
                warnings.push(e);
                HostStore::default()
            }
            None => HostStore::default(),
        };
        let (ai, ai_warn) = Ai::load();
        unreadable = unreadable.or(ai_warn.clone());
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
        app.load_sync(unreadable);
        let task = match launch {
            Launch::Local => app.new_local(),
            Launch::Alias(name) => app.connect_alias(&name),
            Launch::Ssh { chain, opts } => {
                let name = chain.last().map(HostSpec::label).unwrap_or_default();
                app.open_ssh(name, chain, opts, Vec::new(), Env::None)
            }
        };
        let check = if app.settings.update_check { Task::done(Message::UpdateCheck) } else { Task::none() };
        (app, Task::batch([task, Task::done(Message::InstallMenu), check, crate::glass::apply()]))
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
        let changes = Arc::default();
        let passwords = sync::watched(passwords, &changes);
        let mut ai = ai;
        ai.watch(|keys| sync::watched(keys, &changes));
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
            backup: BackupPage::Idle,
            backup_seq: 0,
            sync: Sync::off(changes),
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
            host_pick: 0,
            attach_confirm: None,
            settings: Settings::default(),
            settings_path: None,
            settings_draft: None,
            state_dirty: false,
            search: None,
            close_confirm: None,
            full_confirm: None,
            pick_menu: None,
            host_menu: None,
            host_hover: None,
            delete_confirm: None,
            rename: None,
            last_tab_click: None,
            resizing: false,
            sidebar_tab: SidebarTab::Servers,
            collapsed_groups: Vec::new(),
            prod_guard: true,
            fold: 0.0,
            typed_at: std::time::Instant::now(),
            fold_clock: None,
            scrolled_at: None,
            block_hover: None,
            panel_shown: None,
            panel_seen: None,
            group_fold: None,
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

    #[cfg(test)]
    pub(crate) fn set_user_config_for_tests(&mut self, text: &str) {
        self.user_config = text.into();
        self.rebuild_config();
    }

    #[cfg(test)]
    pub(crate) fn reload_config_for_tests(&mut self) {
        self.rebuild_config();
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
        let display = self.display_of(alias);
        self.open_target(alias, display)
    }

    /// Whether a search for `query` finds this server: by its name, alias, address, user or group.
    pub fn host_matches(&self, e: &coshell_ssh::config::HostEntry, query: &str) -> bool {
        let group = self.host_store.get(&e.alias).and_then(|d| d.group.as_deref()).unwrap_or_default();
        let port = e.port.map(|p| format!(":{p}")).unwrap_or_default();
        let address = format!("{}@{}{port}", e.user.as_deref().unwrap_or_default(), e.host());
        crate::hangul::matches(&[&self.display_of(&e.alias), &e.alias, &address, group, self.env_of(&e.alias).label()], query)
    }

    /// The server Enter opens while searching: the first one listed, unless ↑ or ↓ moved on.
    pub fn picked_host(&self) -> Option<String> {
        let found = self.found_hosts();
        found.get(self.host_pick.min(found.len().saturating_sub(1))).cloned()
    }

    /// The servers a search found, in the order they are on screen. Empty when not searching.
    fn found_hosts(&self) -> Vec<String> {
        if self.host_filter.trim().is_empty() {
            Vec::new()
        } else if self.server_page() {
            crate::ui_servers::board(self).into_iter().flat_map(|(_, v)| v).map(|c| c.alias).collect()
        } else {
            crate::ui_sidebar::listed(self).into_iter().flat_map(|(.., v)| v).map(|e| e.alias.clone()).collect()
        }
    }

    /// Whether the server page fills the window: opened, or with no session to show.
    fn server_page(&self) -> bool {
        self.host_view || self.tabs.is_empty()
    }

    /// The search field on screen.
    fn host_search(&self) -> &'static str {
        if self.server_page() { SERVERS_SEARCH_INPUT } else { SIDEBAR_SEARCH_INPUT }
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
            hash_typed: false,
            auto_forwards: Vec::new(),
            save_passwords: Vec::new(),
            metas: Vec::new(),
            next_seq: 0,
            full_allow: false,
            cleared_seq: 0,
            git: Default::default(),
            sig: None,
            live_since: None,
            watch: None,
            exited_at: None,
            stats: None,
            reading: None,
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

    /// What floats over the window, the top one first: the same order `ui::view` stacks them in.
    /// One place says which dialog is in front, so Escape closes that one and the terminal
    /// behind it gets no keys.
    pub fn overlay(&self) -> Option<Overlay> {
        let tab = self.active_tab();
        if self.update_confirm && self.update.is_some() {
            Some(Overlay::Update)
        } else if self.about {
            Some(Overlay::About)
        } else if self.palette.is_some() {
            Some(Overlay::Palette)
        } else if tab.is_some_and(|t| t.files.confirm.is_some()) {
            Some(Overlay::FilesConfirm)
        } else if self.full_confirm.is_some() {
            Some(Overlay::FullAllow)
        } else if self.delete_confirm.is_some() {
            Some(Overlay::DeleteHost)
        } else if self.close_confirm.is_some() {
            Some(Overlay::CloseTab)
        } else if tab.is_some_and(|t| t.prompt.is_some()) {
            Some(Overlay::Prompt)
        } else if self.attach_confirm.is_some() {
            Some(Overlay::Attach)
        } else if self.editor.is_some() {
            Some(Overlay::Editor)
        } else if self.key_import.is_some() {
            Some(Overlay::KeyImport)
        } else if self.settings_draft.is_some() {
            Some(Overlay::Settings)
        } else if self.tunnel_panel {
            Some(Overlay::Tunnels)
        } else {
            None
        }
    }

    /// Terminal accepts keys only with no overlay on top, and nothing else holding the keyboard
    /// (the server page, the search field, a tab being renamed).
    pub fn terminal_active(&self, tab: &Tab) -> bool {
        self.overlay().is_none()
            && tab.prompt.is_none()
            && self.ai.settings.is_none()
            && !self.update_confirm
            && !self.host_view
            && self.search.is_none()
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
            tab.full_allow = false;
            tab.chat.stop();
            tab.title.clear();
        }
        task
    }

    fn focus_terminal(&mut self) -> Task<Message> {
        // While a command the assistant typed runs, the keyboard is the program's (a password,
        // a [Y/n]), even with the question dock open.
        let busy = self.active_tab().is_some_and(|t| self.program_has_dock(t));
        if !busy && self.ask.as_ref().is_some_and(|(id, _)| Some(*id) == self.active) {
            return self.focus_ask();
        }
        self.term_focus = (self.term_focus.0 + 1, true);
        iced::advanced::widget::operate(iced::advanced::widget::operation::focusable::unfocus())
    }

    /// A command the assistant typed is running in `tab` and the dock is that program's: its
    /// input row instead of the question field. Not while a question is being typed there, so
    /// the rest of a sentence never lands in the shell.
    pub fn program_has_dock(&self, tab: &Tab) -> bool {
        let typing = self.ask.as_ref().is_some_and(|(id, q)| *id == tab.id && !q.trim_start_matches('#').is_empty());
        tab.chat.running_exec() && !typing
    }

    /// The assistant started or finished a command in tab `id`: the keyboard follows the dock,
    /// but only in the tab in front and when no dialog or other field has it.
    fn agent_focus(&mut self, id: TabId) -> Task<Message> {
        let ours = self.active == Some(id) && self.active_tab().is_some_and(|t| self.terminal_active(t)) && self.rename.is_none() && self.run_input.is_none();
        let typing = self.ask.as_ref().is_some_and(|(_, q)| !q.trim_start_matches('#').is_empty());
        if ours && !typing { self.focus_terminal() } else { Task::none() }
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
        Task::batch([self.update(Message::AiSuggest(id, q)), focus])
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

    /// A live tab whose shell has not shown a prompt yet, within the time a prompt takes to come.
    pub fn awaiting_prompt(&self, tab: &Tab) -> bool {
        tab.sig.is_none() && tab.live_since.is_some_and(|at| at.elapsed() < PROMPT_WAIT)
    }

    /// Keys for the shell. In block view, Enter on `# question` asks the AI instead, Enter
    /// on a command records when it started, and Tab / → take the inline suggestion.
    fn terminal_input(&mut self, id: TabId, bytes: Vec<u8>) -> Task<Message> {
        self.typed_at = std::time::Instant::now();
        let hash_typed = self.tab_mut(id).is_some_and(|t| {
            let typed = t.hash_typed;
            // Enter, Ctrl+C and Ctrl+U are done with the line.
            t.hash_typed = (typed && !matches!(bytes.as_slice(), b"\r" | b"\x03" | b"\x15")) || bytes.contains(&b'#');
            typed
        });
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
        let Tab { phase: Phase::Live(s), exited: false, metas, next_seq, sig, .. } = tab else { return Task::none() };
        let Some(typed) = typed else {
            s.write(&bytes);
            return Task::none();
        };
        match bytes.as_slice() {
            b"\r" => {
                // The line is read off the screen, where a program can print a prompt and a
                // question of its own with the real prompt after them: that is not the user asking.
                let printed = sig.as_ref().is_some_and(|s| match s {
                    crate::blocks::Sig::UserHost(at) => typed.contains(at),
                    // A bare `#` or `$` is in many a question.
                    crate::blocks::Sig::Raw(at) => at.trim().chars().count() > 3 && typed.contains(at.trim()),
                });
                if let Some(q) = typed.trim_start().strip_prefix('#').filter(|_| hash_typed && !printed) {
                    // Clear the line in the shell (end, then kill to start) and ask the AI.
                    s.write(b"\x05\x15");
                    let q = q.trim().to_string();
                    if q.is_empty() {
                        return Task::none();
                    }
                    return self.ask_from_terminal(id, q);
                }
                if !typed.trim().is_empty() && !typed.trim_start().starts_with('#') {
                    metas.push(crate::blocks::Meta { seq: *next_seq, ..crate::blocks::Meta::new(&typed, crate::blocks::Source::User) });
                    *next_seq += 1;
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
        self.typed_at = std::time::Instant::now();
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
                    t.push_meta(cmd, crate::blocks::Source::User);
                }
            }
            None => self.notice = Some(tr("여러 줄은 복사해서 사용").into()),
        }
        self.focus_terminal()
    }

    /// How much the assistant may do by itself in `tab`: the app-wide switch, and this tab's full allow.
    pub fn agent_mode(&self, tab: &Tab) -> assist::Agent {
        match (self.settings.ai_auto, tab.full_allow) {
            (false, _) => assist::Agent::Manual,
            (true, true) => assist::Agent::Full,
            (true, false) => assist::Agent::Auto,
        }
    }

    fn mode_of(&self, id: TabId) -> assist::Agent {
        self.tabs.iter().find(|t| t.id == id).map_or(assist::Agent::Manual, |t| self.agent_mode(t))
    }

    fn ai_send(&mut self, id: TabId) -> Task<Message> {
        let mode = self.mode_of(id);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        let target = crate::ui_ai::target_label(tab);
        self.ai.send(id, &mut tab.chat, &target, mode, tab.next_seq)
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
            hash_typed: false,
            auto_forwards: Vec::new(),
            save_passwords: Vec::new(),
            metas: Vec::new(),
            next_seq: 0,
            full_allow: false,
            cleared_seq: 0,
            git: Default::default(),
            sig: None,
            live_since,
            watch: None,
            exited_at: None,
            stats: None,
            reading: None,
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
        self.host_view = false;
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
            hash_typed: false,
            auto_forwards: forwards,
            save_passwords: Vec::new(),
            metas: Vec::new(),
            next_seq: 0,
            full_allow: false,
            cleared_seq: 0,
            git: Default::default(),
            sig: None,
            live_since: None,
            watch: None,
            exited_at: None,
            stats: None,
            reading: None,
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
        tab.full_allow = false;
        tab.chat.stop();
        tab.prompt = None;
        tab.conn = None;
        tab.watch = None;
        let kept = tab.files.unsent();
        tab.files.reset();
        tab.tunnels.clear();
        tab.save_passwords.clear();
        self.say_kept(&kept);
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
            .filter(|(_, h)| self.host_matches(h, &q))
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
            // About the session in front: it shows, even when picked over the server page.
            PaletteItem::AiCheck | PaletteItem::ClearTerm => {
                self.host_view = false;
                self.update(if item == PaletteItem::AiCheck { Message::AiDiagnose } else { Message::TermClear })
            }
            PaletteItem::Tunnels => self.update(Message::TunnelPanel),
            PaletteItem::AiAttach | PaletteItem::NewChat => {
                self.host_view = false;
                let Some(id) = self.active else { return Task::none() };
                self.update(if item == PaletteItem::AiAttach { Message::AiAttach(id) } else { Message::AiNewChat(id) })
            }
        }
    }

    // ------------------------------------------------------------ update

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        // Files belong to the server in front (its dock button): with no server there, or once
        // its session has ended, the side panel goes back to the server list.
        if self.sidebar_tab == SidebarTab::Files && !self.active_tab().is_some_and(|t| !t.is_local() && !t.exited) {
            self.sidebar_tab = SidebarTab::Servers;
        }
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
                            let kept = tab.files.unsent();
                            tab.files.reset();
                            self.say_kept(&kept);
                        }
                    }
                }
                Task::none()
            }
            Message::Input(id, bytes) => {
                self.typed_at = std::time::Instant::now();
                self.terminal_input(id, bytes)
            }
            Message::CaretBlink => Task::none(),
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
                // Going to a session puts the server page away. The click that does so is not the
                // first of two that start a rename.
                let from_page = std::mem::take(&mut self.host_view);
                let now = std::time::Instant::now();
                let again = self.active == Some(id)
                    && self.last_tab_click.is_some_and(|(t, at)| t == id && now.duration_since(at) < TAB_DOUBLE_CLICK);
                self.last_tab_click = (!from_page).then_some((id, now));
                self.active = Some(id);
                if again && let Some(name) = self.active_tab().map(|t| t.display_name().to_string()) {
                    self.rename = Some((id, name));
                    return Task::batch([iced::widget::operation::focus(RENAME_INPUT), iced::widget::operation::select_all(RENAME_INPUT)]);
                }
                self.rename = None;
                let stats = if self.tabs.iter().any(|t| t.id == id && t.stats.is_none()) { Task::done(Message::StatsTick) } else { Task::none() };
                // The page's search field may have had the keyboard.
                let focus = if from_page && self.active_tab().is_some_and(|t| t.prompt.is_none()) { self.focus_terminal() } else { self.focus_prompt() };
                Task::batch([stats, focus])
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
                self.typed_at = std::time::Instant::now();
                // Only when the terminal owns the keyboard: a dialog's field must not leak into the shell.
                if let (Some(text), Some(tab)) = (text, self.active_tab())
                    && self.terminal_active(tab)
                    && !tab.exited
                    && let Phase::Live(s) = &tab.phase
                {
                    let bracketed = s.term().lock().mode().contains(coshell_term::alacritty_terminal::term::TermMode::BRACKETED_PASTE);
                    s.write(&crate::terminal::paste_bytes(&text, bracketed));
                    if text.contains('#') && let Some(t) = self.active.and_then(|id| self.tab_mut(id)) {
                        t.hash_typed = true;
                    }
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
            Message::DividerDragStart => {
                self.resizing = true;
                Task::none()
            }
            Message::DividerDragTo(x) => {
                if !self.resizing {
                    return Task::none();
                }
                let room = (self.settings.window.width - TERMINAL_MIN_W).max(settings::SIDEBAR_W_MIN);
                self.settings.sidebar_width = x.clamp(settings::SIDEBAR_W_MIN, settings::SIDEBAR_W_MAX.min(room));
                self.state_dirty = true;
                Task::none()
            }
            Message::DividerDragEnd => {
                self.resizing = false;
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
            Message::TermInsert(cmd) => self.type_into_terminal(&cmd, false),
            Message::TermClear => {
                let Some(id) = self.active else { return Task::none() };
                if let Some(t) = self.tab_mut(id)
                    && let Phase::Live(s) = &t.phase
                    && !t.exited
                {
                    s.write(b"\x0c");
                    t.metas.clear();
                    // What was said since the last command is from before the clearing too.
                    t.next_seq += 1;
                    t.cleared_seq = t.next_seq;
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
                    let shown = t.stats.get_or_insert_with(|| st.clone());
                    *shown = crate::metrics::Stats { cpu: shown.cpu, mem: shown.mem, disk: shown.disk, ..st.clone() };
                    shown.step_to(&st);
                    t.reading = Some((st, std::time::Instant::now()));
                }
                Task::none()
            }
            Message::StatsStep => {
                for t in &mut self.tabs {
                    if let (Some(shown), Some((to, _))) = (&mut t.stats, &t.reading) {
                        shown.step_to(to);
                    }
                }
                Task::none()
            }
            Message::BlockTick => {
                self.block_tick();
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
                self.fold = now.duration_since(start).as_secs_f32() % crate::ui_ai::CYCLE_SECS;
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
                // The command line is masked like the output: a token typed on it must not leave in the question.
                let question = tf("방금 실행한 `{0}` 결과를 분석하고 필요한 조치를 알려줘.", &[&coshell_ai::redact::mask(&cmd).0]);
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
                if (q.is_empty() && chat.attachment.is_none()) || chat.is_working() {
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
            Message::SettingsKeys => {
                self.open_settings(SettingsTab::Keys);
                Task::none()
            }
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
            m @ (Message::BackupMake
            | Message::BackupPassword(_)
            | Message::BackupAgain(_)
            | Message::BackupSave
            | Message::BackupSaved(..)
            | Message::BackupPick
            | Message::BackupPicked(..)
            | Message::BackupOpen
            | Message::BackupOpened(..)
            | Message::BackupTunnels(_)
            | Message::BackupApply
            | Message::BackupApplied(..)
            | Message::BackupCancel) => self.update_backup(m),
            m @ (Message::SyncTurnOn
            | Message::SyncFolder(_)
            | Message::SyncCode(_)
            | Message::SyncJoin
            | Message::SyncChecked(..)
            | Message::SyncCancel
            | Message::SyncCopyCode
            | Message::SyncOff
            | Message::SyncNow
            | Message::SyncTick
            | Message::SyncLooked(_)
            | Message::SyncPlanned(_)
            | Message::SyncDone(_)) => self.update_sync(m),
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
                if self.settings_draft.is_some() {
                    return Task::none();
                }
                // The appearance may have changed, and the glass under the window with it.
                Task::batch([self.focus_terminal(), crate::glass::apply()])
            }
            Message::SettingsFonts => {
                let Some(d) = &mut self.settings_draft else { return Task::none() };
                d.fonts = if d.fonts.is_some() { None } else { Some(String::new()) };
                if d.fonts.is_some() { Task::batch([iced::widget::operation::focus(FONT_SEARCH_INPUT), self.show_font()]) } else { Task::none() }
            }
            m @ (Message::SettingsLanguage(_)
            | Message::SettingsFontQuery(_)
            | Message::SettingsFontDone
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
                // The tunnels are the session's in front: it shows behind them.
                self.host_view &= !self.tunnel_panel;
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
                // Emptied with its ✕: the keyboard stays in the field.
                let cleared = f.is_empty() && self.settings_draft.is_none();
                self.host_filter = f;
                self.host_pick = 0;
                if cleared { iced::widget::operation::focus(self.host_search()) } else { Task::none() }
            }
            Message::HostPick => {
                let Some(alias) = self.picked_host() else { return Task::none() };
                self.host_filter.clear();
                match self.tabs.iter().find(|t| t.alias.as_ref() == Some(&alias) && !t.exited).map(|t| t.id) {
                    Some(id) => self.update(Message::Activate(id)),
                    None => self.connect_alias(&alias),
                }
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
            // Named one by one, so a new message cannot fall through to the assistant unnoticed.
            m @ (Message::AskToggle
            | Message::AiProfile(_)
            | Message::AiPickMenu(_)
            | Message::AiStop(_)
            | Message::AiEvent(..)
            | Message::AiAttach(_)
            | Message::AiDetach(_)
            | Message::AiNewChat(_)
            | Message::AiRetry(_)
            | Message::AiSuggest(..)
            | Message::AttachConfirm
            | Message::AttachCancel
            | Message::AiCopy(_)
            | Message::AgentDone(..)
            | Message::AgentToggle(..)
            | Message::AiMode(..)
            | Message::FullAllowConfirm
            | Message::FullAllowCancel
            | Message::AiRun(..)
            | Message::AiSettingsOpen
            | Message::AiSettingsSaveKey
            | Message::AiSettingsDeleteKey
            | Message::AiSettingsAdd
            | Message::AiSettingsRemove
            | Message::AiSettingsFetch(_)
            | Message::AiSettingsSelect(_)
            | Message::AiSettingsName(_)
            | Message::AiSettingsFormat(_)
            | Message::AiSettingsBase(_)
            | Message::AiSettingsModel(_)
            | Message::AiSettingsTypeModel
            | Message::AiSettingsKey(_)
            | Message::AiSettingsUse
            | Message::AiSettingsAdvanced
            | Message::AiSettingsAdv(..)
            | Message::AiSettingsAuth(_)
            | Message::AiSettingsHeaders(_)
            | Message::AiSettingsExtra(_)
            | Message::AiModels(..)) => self.update_ai(m),
        }
    }

    fn on_shortcut(&mut self, s: Shortcut) -> Task<Message> {
        match s {
            Shortcut::Palette => self.update(Message::OpenPalette),
            Shortcut::NewLocal => self.new_local(),
            // Over the server page it puts the page away, not a session that is out of sight.
            Shortcut::CloseTab if self.host_view && !self.tabs.is_empty() => self.update(Message::HostView),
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
                    Some(i) if n > 1 || self.host_view => {
                        let id = self.tabs[(i as i32 + d).rem_euclid(n) as usize].id;
                        let shown = self.update(Message::Activate(id));
                        // Keys are not the first click of a rename.
                        self.last_tab_click = None;
                        shown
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
                if self.server_page() && self.overlay().is_none() {
                    return iced::widget::operation::focus(SERVERS_SEARCH_INPUT);
                }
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
                crate::fonts::set_code(&self.settings.font_family, self.settings.font_size);
                self.state_dirty = true;
                Task::none()
            }
            Shortcut::Settings => self.update(if self.settings_draft.is_some() { Message::SettingsClose } else { Message::SettingsOpen }),
            Shortcut::Escape if self.active_tab().is_some_and(|t| t.files.has_popup()) => match self.active {
                Some(id) => self.update(Message::Files(id, FilesMsg::Dismiss)),
                None => Task::none(),
            },
            Shortcut::Escape if self.pick_menu.is_some() => self.update(Message::AiPickMenu(None)),
            Shortcut::Escape if self.host_menu.is_some() => self.update(Message::HostMenu(None)),
            Shortcut::Escape if self.settings_draft.as_ref().is_some_and(|d| d.fonts.is_some()) => self.update(Message::SettingsFonts),
            // Escape closes what is in front, whatever is open under it.
            Shortcut::Escape if self.overlay().is_some() => {
                let close = match (self.overlay(), self.active) {
                    (Some(Overlay::Update), _) => Message::UpdateCancel,
                    (Some(Overlay::About), _) => Message::About,
                    (Some(Overlay::Palette), _) => Message::ClosePalette,
                    (Some(Overlay::FilesConfirm), Some(id)) => Message::Files(id, FilesMsg::Dismiss),
                    (Some(Overlay::FullAllow), _) => Message::FullAllowCancel,
                    (Some(Overlay::DeleteHost), _) => Message::HostDeleteCancel,
                    (Some(Overlay::CloseTab), _) => Message::CloseCancel,
                    (Some(Overlay::Prompt), Some(id)) => Message::PromptCancel(id),
                    (Some(Overlay::Attach), _) => Message::AttachCancel,
                    (Some(Overlay::Editor), _) => Message::HostEditorClose,
                    (Some(Overlay::KeyImport), _) => Message::KeyImportClose,
                    (Some(Overlay::Settings), _) => Message::SettingsClose,
                    (Some(Overlay::Tunnels), _) => Message::TunnelPanel,
                    _ => return Task::none(),
                };
                self.update(close)
            }
            Shortcut::Nth(n) => match self.tabs.get(n).map(|t| t.id) {
                Some(id) => self.update(Message::Activate(id)),
                None => Task::none(),
            },
            Shortcut::Ask => self.update(Message::AskToggle),
            Shortcut::Sidebar => self.update(Message::SidebarToggle),
            Shortcut::StatusBar => self.update(Message::StatusBarToggle),
            Shortcut::Servers => self.update(Message::HostView),
            Shortcut::Escape if self.server_page() && !self.host_filter.is_empty() => self.update(Message::HostFilter(String::new())),
            Shortcut::Escape if self.host_view && !self.tabs.is_empty() && self.editor.is_none() && self.palette.is_none() => {
                self.update(Message::HostView)
            }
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
            s @ (Shortcut::Up | Shortcut::Down) if self.settings_draft.as_ref().is_some_and(|d| d.fonts.is_some()) => self.step_font(if s == Shortcut::Up { -1 } else { 1 }),
            s @ (Shortcut::Up | Shortcut::Down) if self.server_page() && self.overlay().is_none() => {
                let last = self.found_hosts().len().saturating_sub(1);
                self.host_pick = if s == Shortcut::Up { self.host_pick.min(last).saturating_sub(1) } else { (self.host_pick + 1).min(last) };
                Task::none()
            }
            Shortcut::Up | Shortcut::Down => Task::none(),
        }
    }

    fn close(&mut self, id: TabId) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        // Dropping the tab drops pending replies (→ reject) and the session (→ disconnect).
        self.tabs[i].chat.stop();
        let kept = self.tabs[i].files.unsent();
        self.tabs.remove(i);
        self.say_kept(&kept);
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
        if self.full_confirm == Some(id) {
            self.full_confirm = None;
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

    /// A server just came up in tab `id`. In front, the side panel turns to its files: what
    /// there is to work on. A tab in the background leaves the panel where the user is, and a
    /// closed sidebar stays closed (it opens on the files).
    pub(crate) fn connected(&mut self, id: TabId) {
        if self.active == Some(id) && !self.host_view {
            self.sidebar_tab = SidebarTab::Files;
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
                        self.connected(id);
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
        let resize = if self.resizing { event::listen_with(on_divider_drag) } else { Subscription::none() };
        #[cfg(target_os = "macos")]
        let menu = Subscription::run(crate::menu::events);
        #[cfg(not(target_os = "macos"))]
        let menu = Subscription::none();
        let updates = if self.settings.update_check {
            iced::time::every(crate::update::CHECK_EVERY).map(|_| Message::UpdateCheck)
        } else {
            Subscription::none()
        };
        let sync = iced::time::every(if self.sync.config.is_some() { sync::EVERY } else { sync::EVERY_OFF }).map(|_| Message::SyncTick);
        let stats = if self.tabs.iter().any(|t| matches!(t.phase, Phase::Live(_)) && !t.exited) {
            iced::time::every(crate::metrics::POLL_EVERY).map(|_| Message::StatsTick)
        } else {
            Subscription::none()
        };
        // Figures on their way to a new reading; still again within half a second.
        let easing = if self.tabs.iter().any(|t| t.stats.as_ref().zip(t.reading.as_ref()).is_some_and(|(s, (to, _))| s != to)) {
            iced::time::every(STATS_STEP).map(|_| Message::StatsStep)
        } else {
            Subscription::none()
        };
        let blocks = if self.tabs.iter().any(|t| t.metas.last().is_some_and(|m| m.took.is_none())) {
            iced::time::every(BLOCK_TICK).map(|_| Message::BlockTick)
        } else {
            Subscription::none()
        };
        // The caret blinks while the keyboard is the shell's.
        let caret = if !self.host_view && self.active_tab().is_some_and(|t| self.terminal_active(t) && self.ask.is_none() && self.run_input.is_none()) {
            iced::time::every(crate::ui_term::CARET_BLINK).map(|_| Message::CaretBlink)
        } else {
            Subscription::none()
        };
        // The dots after "working" count up in the stream, whether or not the question dock is open.
        let fold = if self.active_tab().is_some_and(|t| t.chat.is_working()) {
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
        // Every frame while rows slide in or a group folds.
        let files_moving = self.settings.sidebar_open && self.sidebar_tab == SidebarTab::Files && self.active_tab().is_some_and(|t| t.files.animating());
        let servers = self.settings.sidebar_open && self.sidebar_tab == SidebarTab::Servers;
        let servers_moving = servers && (self.servers_intro().is_some() || self.group_fold.as_ref().is_some_and(|(g, ..)| self.group_folding(g).is_some()));
        // An arc runs round a connecting server's dot while the list is on screen; a connected
        // one is still, so an idle window draws nothing.
        let linking = servers && self.tabs.iter().any(|t| t.alias.is_some() && !t.exited && matches!(t.phase, Phase::Connecting));
        // Connecting: the route's light runs. Just ended: the banner slides in.
        let connecting = self.active_tab().is_some_and(|t| matches!(t.phase, Phase::Connecting));
        let ending = self.active_tab().and_then(|t| t.exited_at).is_some_and(|at| at.elapsed() < crate::ui::BANNER_IN);
        let motion = if files_moving || servers_moving || connecting || ending {
            iced::window::frames().map(|_| Message::Tick)
        } else if linking {
            iced::time::every(LINK_ARC_TICK).map(|_| Message::Tick)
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
        Subscription::batch([event::listen_with(on_event), tick, persist, notice, resize, menu, updates, sync, stats, easing, blocks, caret, fold, transfers, edits, follow, scrollbar, branch, starting, motion])
    }
}

fn live(id: TabId, mut session: Session) -> (Phase, Task<Message>) {
    let events = session.take_events().expect("fresh session has events");
    (Phase::Live(session), Task::run(events, move |e| Message::Term(id, e)))
}

/// Mouse events while the sidebar's divider is held.
fn on_divider_drag(ev: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    match ev {
        Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::DividerDragTo(position.x)),
        Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => Some(Message::DividerDragEnd),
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
            'l' => Shortcut::Ask,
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
