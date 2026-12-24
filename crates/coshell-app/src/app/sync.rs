//! Settings › Sync: looking every few seconds whether there is something to exchange
//! ([`crate::sync`]), and giving what comes in to the app.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use super::backup::off_thread;
use super::*;
use crate::sync::{self, CODE, Config, Job, Plan, Print, Watched};
use coshell_ai::ProfileStore;

/// How often to look. Looking takes file sizes and times only.
pub(super) const EVERY: Duration = Duration::from_secs(5);

pub struct Sync {
    /// Set while sync is on.
    pub config: Option<Config>,
    /// Keeps the link code.
    pub store: Arc<dyn SecretStore>,
    pub page: SyncPage,
    pub status: SyncStatus,
    /// Counts changes to the keychain ([`Watched`]).
    changes: Arc<AtomicU64>,
    /// A file could not be read at the start: what is here is not what the user has.
    halted: bool,
    busy: bool,
    /// As it was at the last exchange: nothing to do while it stays so.
    seen: Option<Seen>,
}

#[derive(Default)]
pub enum SyncPage {
    #[default]
    Idle,
    /// Other computers share through this folder already: their code.
    Code { folder: PathBuf, code: Zeroizing<String>, busy: bool, error: Option<String> },
}

#[derive(Default)]
pub struct SyncStatus {
    pub last: Option<SystemTime>,
    pub computers: usize,
    pub error: Option<String>,
}

#[derive(PartialEq)]
struct Seen {
    files: Print,
    settings: Settings,
    hosts: HostStore,
    ai: ProfileStore,
    secrets: u64,
}

impl Sync {
    pub(super) fn off(changes: Arc<AtomicU64>) -> Self {
        Self { config: None, store: Arc::new(Keychain(sync::SERVICE)), page: SyncPage::Idle, status: SyncStatus::default(), changes, halted: false, busy: false, seen: None }
    }

    pub(super) fn is_live(&self) -> bool {
        self.config.is_some() && !self.halted
    }
}

/// The part of the settings that is shared.
fn shared_settings(s: &Settings) -> Settings {
    Settings::default().restored_from(s)
}

impl CoShell {
    fn config_dir(&self) -> Option<PathBuf> {
        self.hosts_path.as_deref().and_then(Path::parent).map(Path::to_path_buf)
    }

    /// Take up sync where the last run left it. `unreadable`: a file of ours that could not be read.
    pub(crate) fn load_sync(&mut self, unreadable: Option<String>) {
        let Some(dir) = self.config_dir() else { return };
        let mut config = match Config::load(&dir) {
            Ok(Some(c)) => c,
            Ok(None) => return,
            Err(e) => {
                self.notice = Some(e);
                return;
            }
        };
        // Lost or unreadable is not deleted: the next exchange takes back what is shared.
        let lost = ["hosts.toml", "settings.toml", "ai.toml"].iter().any(|f| !dir.join(f).exists());
        if (lost || unreadable.is_some()) && !config.rejoin {
            config.rejoin = true;
            if let Err(e) = config.save(&dir) {
                self.sync.halted = true;
                self.sync.status.error = Some(e);
            }
        }
        if let Some(e) = unreadable {
            self.sync.halted = true;
            self.sync.status.error = Some(tf("설정 파일을 읽지 못해 동기화를 멈췄습니다. 고친 뒤 앱을 다시 시작하세요: {0}", &[&e]));
        }
        self.sync.config = Some(config);
    }

    /// Changes from elsewhere would get in the way of what the user is doing.
    fn sync_waits(&self) -> bool {
        let edited = self.settings_draft.as_ref().is_some_and(|d| {
            shared_settings(&d.s) != shared_settings(&self.settings) || d.scrollback != self.settings.scrollback.to_string() || d.attach_lines != self.settings.ai_attach_lines.to_string()
        });
        edited || self.ai.is_edited() || self.editor.is_some() || self.key_import.is_some() || !matches!(self.backup, BackupPage::Idle)
    }

    fn sync_ready(&self) -> bool {
        self.sync.is_live() && !self.sync.busy && !self.sync_waits()
    }

    fn sync_look(&self) -> Option<(PathBuf, PathBuf)> {
        Some((self.sync.config.as_ref().filter(|_| self.sync_ready())?.folder.clone(), self.config_dir()?))
    }

    /// An exchange, if anything is different from the last one.
    fn sync_begin(&mut self, files: Result<Print, String>) -> Option<Job> {
        self.sync.busy = false;
        if !self.sync_ready() {
            return None;
        }
        let files = match files {
            Ok(f) => f,
            Err(e) => {
                self.sync.seen = None;
                self.sync_problem(Some(e));
                return None;
            }
        };
        let secrets = self.sync.changes.load(Ordering::Relaxed);
        let seen = Seen { files, settings: shared_settings(&self.settings), hosts: self.host_store.clone(), ai: self.ai.store.clone(), secrets };
        if self.sync.seen.as_ref() == Some(&seen) {
            return None;
        }
        self.sync.seen = Some(seen);
        self.sync.busy = true;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        Some(Job {
            config: self.sync.config.clone()?,
            dir: self.config_dir()?,
            source: self.backup_source(),
            passwords: self.passwords.clone(),
            api: self.ai.secrets(),
            store: self.sync.store.clone(),
            now,
        })
    }

    /// Take in what came. `Some`: saved here, to be recorded; and whether the look may have changed.
    fn sync_planned(&mut self, result: Result<Arc<Plan>, String>) -> Option<(Plan, bool)> {
        self.sync.busy = false;
        let mut plan = match result {
            Ok(p) => Arc::unwrap_or_clone(p),
            Err(e) => {
                self.sync_problem(Some(e));
                return None;
            }
        };
        // Turned off, or an editor opened meanwhile. Nothing is recorded, so it all comes again.
        if !self.sync_ready() {
            self.sync.seen = None;
            return None;
        }
        let new = plan.apply(&self.settings, &self.host_store, &self.ai.store);
        let notice = self.notice.take();
        let mut failed = None;
        if new.hosts != self.host_store {
            self.host_store = new.hosts;
            let _ = self.persist_hosts(None);
            failed = failed.or(self.notice.take());
            self.retag_tabs(|_| true);
        }
        let restyled = new.settings != self.settings;
        if restyled {
            self.settings = new.settings;
            self.apply_settings();
            self.persist_settings();
            failed = failed.or(self.notice.take());
        }
        let ai_changed = new.ai != self.ai.store;
        if ai_changed {
            failed = failed.or(self.ai.replace(new.ai).err());
        }
        self.notice = notice;
        self.refresh_keys();
        // An open settings window shows what is now, or saving it would bring the old back.
        if let Some(d) = &self.settings_draft
            && (restyled || ai_changed)
        {
            let (tab, term_tab) = (d.tab, d.term_tab);
            self.open_settings(tab);
            if let Some(d) = &mut self.settings_draft {
                d.term_tab = term_tab;
            }
        }
        if failed.is_some() {
            self.sync_problem(failed);
            return None;
        }
        self.sync.busy = true;
        self.sync.status.computers = plan.computers;
        let problem = plan.problem.take();
        self.sync_problem(problem);
        Some((plan, restyled))
    }

    fn sync_done(&mut self, result: Result<(), String>) {
        self.sync.busy = false;
        match result {
            Ok(()) => {
                self.sync.status.last = Some(SystemTime::now());
                if let Some(c) = &mut self.sync.config {
                    c.rejoin = false;
                }
            }
            Err(e) => {
                self.sync.seen = None;
                self.sync_problem(Some(e));
            }
        }
    }

    /// Kept on the page; said once when it is new.
    fn sync_problem(&mut self, problem: Option<String>) {
        if let Some(p) = &problem
            && self.sync.status.error != problem
        {
            self.notice = Some(tf("동기화: {0}", &[p]));
        }
        self.sync.status.error = problem;
    }

    /// The production lock goes by the tab's mark. A server no longer listed keeps its own.
    pub(super) fn retag_tabs(&mut self, changed: impl Fn(&str) -> bool) {
        for t in &mut self.tabs {
            if let Some(h) = t.alias.as_deref().filter(|a| changed(a)).and_then(|a| self.host_store.get(a)) {
                t.env = h.env;
            }
        }
    }

    fn turn_on(&mut self, folder: PathBuf, code: &str) -> Result<(), String> {
        let dir = self.config_dir().ok_or_else(|| tr("HOME을 알 수 없어 설정을 저장할 수 없습니다").to_string())?;
        if self.sync.halted {
            return Err(self.sync.status.error.clone().unwrap_or_default());
        }
        // All there from now on: one missing later was lost.
        self.notice = None;
        let _ = self.persist_hosts(None);
        self.persist_settings();
        if let Some(e) = self.notice.take() {
            return Err(e);
        }
        self.ai.replace(self.ai.store.clone())?;
        self.sync.store.set(CODE, code)?;
        let config = Config::new(folder)?;
        config.save(&dir)?;
        self.sync.config = Some(config);
        (self.sync.page, self.sync.status, self.sync.seen) = (SyncPage::Idle, SyncStatus::default(), None);
        Ok(())
    }

    /// The typed code, if it can be one, to be tried on the folder.
    fn join_begin(&mut self) -> Option<(PathBuf, String)> {
        let SyncPage::Code { folder, code, busy, error } = &mut self.sync.page else { return None };
        if *busy {
            return None;
        }
        let Some(parsed) = sync::parse_code(code) else {
            *error = Some(tr("연결 코드가 올바르지 않습니다. 다른 컴퓨터의 설정에서 복사해 붙여넣으세요").into());
            return None;
        };
        (*busy, *error) = (true, None);
        *code = Zeroizing::new(parsed.clone());
        Some((folder.clone(), parsed))
    }

    fn join_checked(&mut self, result: Result<(), String>) {
        let SyncPage::Code { folder, code, busy: true, .. } = &self.sync.page else { return };
        let (folder, code) = (folder.clone(), code.clone());
        if let Err(e) = result.and_then(|()| self.turn_on(folder, &code))
            && let SyncPage::Code { busy, error, .. } = &mut self.sync.page
        {
            (*busy, *error) = (false, Some(e));
        }
    }

    pub(super) fn update_sync(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::SyncTurnOn => return Task::perform(async { Some(rfd::AsyncFileDialog::new().pick_folder().await?.path().to_path_buf()) }, Message::SyncFolder),
            Message::SyncFolder(Some(picked)) if self.sync.config.is_none() => {
                let folder = sync::shared_root(picked);
                if sync::shared_exists(&folder) {
                    self.sync.page = SyncPage::Code { folder, code: Default::default(), busy: false, error: None };
                } else if let Err(e) = sync::new_code().and_then(|code| self.turn_on(folder, &code)) {
                    self.notice = Some(tf("동기화를 켜지 못했습니다: {0}", &[&e]));
                } else {
                    return Task::done(Message::SyncTick);
                }
            }
            Message::SyncCode(v) => {
                if let SyncPage::Code { code, busy: false, error, .. } = &mut self.sync.page {
                    (*code, *error) = (Zeroizing::new(v), None);
                }
            }
            Message::SyncJoin => {
                let seq = self.backup_seq;
                if let Some((folder, code)) = self.join_begin() {
                    return Task::perform(off_thread(move || sync::check_code(&folder, &code)), move |r| Message::SyncChecked(seq, r));
                }
            }
            Message::SyncChecked(from, r) if from == self.backup_seq => {
                self.join_checked(r);
                return Task::done(Message::SyncTick);
            }
            Message::SyncCancel => self.sync.page = SyncPage::Idle,
            Message::SyncCopyCode => match self.sync.store.read(CODE) {
                Ok(Some(code)) => {
                    self.notice = Some(tr("연결 코드를 복사했습니다. 다른 컴퓨터에 붙여넣고 나면 클립보드에서 지우세요. 이 코드로 동기화 파일을 열 수 있습니다.").into());
                    return iced::clipboard::write(code.to_string());
                }
                Ok(None) => self.notice = Some(tr("이 컴퓨터에 연결 코드가 없습니다. 동기화를 껐다가 다시 켜세요").into()),
                Err(e) => self.notice = Some(e),
            },
            Message::SyncOff => {
                let (Some(config), Some(dir)) = (self.sync.config.take(), self.config_dir()) else { return Task::none() };
                let left = config.leave(&dir).and_then(|()| self.sync.store.delete(CODE));
                (self.sync.status, self.sync.seen, self.sync.halted) = (SyncStatus::default(), None, false);
                if let Err(e) = left {
                    self.notice = Some(tf("동기화를 껐지만 지우지 못한 것이 있습니다: {0}", &[&e]));
                }
            }
            Message::SyncNow | Message::SyncTick => {
                if matches!(m, Message::SyncNow) {
                    self.sync.seen = None;
                }
                if let Some((folder, dir)) = self.sync_look() {
                    self.sync.busy = true;
                    return Task::perform(off_thread(move || sync::print(&folder, &dir)), Message::SyncLooked);
                }
            }
            Message::SyncLooked(files) => {
                if let Some(job) = self.sync_begin(files) {
                    return Task::perform(off_thread(move || job.plan().map(Arc::new)), Message::SyncPlanned);
                }
            }
            Message::SyncPlanned(result) => {
                if let Some((plan, restyled)) = self.sync_planned(result) {
                    let record = Task::perform(off_thread(move || plan.commit()), Message::SyncDone);
                    return if restyled { Task::batch([record, crate::glass::apply()]) } else { record };
                }
            }
            Message::SyncDone(result) => self.sync_done(result),
            _ => {}
        }
        Task::none()
    }
}

/// The same steps, one after the other.
#[cfg(test)]
impl CoShell {
    pub(crate) fn sync_blocking(&mut self, stop_before_applying: bool) -> bool {
        let Some((folder, dir)) = self.sync_look() else { return false };
        let Some(job) = self.sync_begin(sync::print(&folder, &dir)) else { return false };
        let planned = job.plan().map(Arc::new);
        if !stop_before_applying && let Some((plan, _)) = self.sync_planned(planned) {
            let done = plan.commit();
            self.sync_done(done);
        }
        true
    }

    pub(crate) fn sync_blocking_until_applied(&mut self) {
        assert!(self.sync_blocking(true));
    }

    pub(crate) fn join_blocking(&mut self) {
        let (folder, code) = self.join_begin().expect("a code to try");
        self.join_checked(sync::check_code(&folder, &code));
    }

    pub(crate) fn hosts_edited(&mut self) {
        let _ = self.persist_hosts(None);
    }

    pub(crate) fn passwords_for_test(&self) -> Arc<dyn SecretStore> {
        self.passwords.clone()
    }

    pub(crate) fn replace_passwords(&mut self, with: Arc<dyn SecretStore>) -> Arc<dyn SecretStore> {
        self.sync.changes.fetch_add(1, Ordering::Relaxed);
        std::mem::replace(&mut self.passwords, with)
    }
}

pub(super) fn watched(inner: Arc<dyn SecretStore>, changes: &Arc<AtomicU64>) -> Arc<dyn SecretStore> {
    Arc::new(Watched { inner, changes: changes.clone() })
}
