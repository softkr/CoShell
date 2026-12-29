//! Settings › Backup: the steps of making a backup and of restoring one.
//!
//! The keychain and the password's key are slow, so they are handled off the UI thread, on
//! copies; the servers, settings and profiles in use change only here, once that is done.

use super::*;
use crate::backup::{self, Payload, Source};

/// Where the backup page is.
#[derive(Default)]
pub enum BackupPage {
    #[default]
    Idle,
    /// Choosing the password of a new backup.
    Make { password: Zeroizing<String>, again: Zeroizing<String>, busy: bool, error: Option<String> },
    /// A file is chosen: its password.
    Open { file: PathBuf, password: Zeroizing<String>, busy: bool, error: Option<String> },
    /// It opened: what restoring it would do.
    Confirm {
        payload: Arc<Payload>,
        password: Zeroizing<String>,
        summary: Summary,
        /// Also restore the tunnels of [`Summary::tunnels`].
        tunnels: bool,
        busy: bool,
        error: Option<String>,
    },
}

/// What a backup holds, in numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub hosts: usize,
    pub keys: usize,
    pub profiles: usize,
    /// Server passwords and key passphrases.
    pub passwords: usize,
    pub api_keys: usize,
    /// Servers on this computer that it would change, by the name they have here.
    pub replaced: Vec<String>,
    /// Imported keys on this computer that it would change.
    pub replaced_keys: Vec<String>,
    /// Servers it only tags: their address is in the other computer's `~/.ssh/config`, not here.
    pub unlisted: Vec<String>,
    /// The servers it adds or changes: where they connect to, and their tunnels.
    pub connections: Vec<String>,
    /// New tunnels that let others in, to this computer or through it. They open by themselves
    /// on connecting, so they are restored only when asked for.
    pub tunnels: Vec<String>,
    /// AI profiles that would send somewhere else, and where to.
    pub moved_profiles: Vec<String>,
    /// How many items the keychain would not give out when the backup was made.
    pub unread: usize,
}

/// The servers as they would be with those of `p`.
fn config_after(p: &Payload, app: &CoShell) -> (HostStore, SshConfig) {
    let mut after = app.host_store.clone();
    after.merge(p.hosts.clone());
    let config = SshConfig::parse(&format!("{}\n{}", after.to_ssh_config(), app.user_config), &app.home);
    (after, config)
}

/// Tunnels that let someone in, from the server to this side (`R`) or from the network to a
/// port here, and that no server here has to the same place yet: those `p` brings, and those
/// that are here but would lead to another server with it.
fn open_tunnels(p: &Payload, app: &CoShell) -> Vec<(String, ForwardSpec)> {
    let (_, after) = config_after(p, app);
    let mut out = Vec::new();
    let here = app.hosts.iter().map(|h| &h.alias).filter(|a| !p.hosts.iter().any(|h| h.alias == **a));
    for alias in p.hosts.iter().map(|h| &h.alias).chain(here) {
        let (now, then) = (app.config.entry(alias), after.entry(alias));
        let same_server = (&now.hostname, now.port, &now.user, &now.proxy_jump) == (&then.hostname, then.port, &then.user, &then.proxy_jump);
        for f in then.forwards {
            if (matches!(f, ForwardSpec::Remote { .. }) || f.is_exposed()) && !(same_server && now.forwards.contains(&f)) {
                out.push((alias.clone(), f));
            }
        }
    }
    out
}

/// `p` without its [`open_tunnels`]. A server whose own tunnel here would follow it to another
/// address is left out: it stays as it is.
pub(crate) fn without_open_tunnels(p: &Payload, app: &CoShell) -> Payload {
    let open = open_tunnels(p, app);
    let mut p = p.clone();
    for h in &mut p.hosts {
        let alias = &h.alias;
        h.forwards.retain(|f| crate::hosts::parse_forward(f).map_or(true, |f| !open.iter().any(|(a, o)| a.eq_ignore_ascii_case(alias) && *o == f)));
    }
    let left = open_tunnels(&p, app);
    p.hosts.retain(|h| !left.iter().any(|(a, _)| a.eq_ignore_ascii_case(&h.alias)));
    p
}

/// `웹 서버: deploy@203.0.113.7:2222 · 경유 bastion · 터널 L:…`
fn connection(h: &HostDef) -> String {
    let mut s = format!("{}: ", h.display());
    if let Some(u) = &h.user {
        s.push_str(&format!("{u}@"));
    }
    s.push_str(h.hostname.as_deref().unwrap_or(&h.alias));
    if let Some(p) = h.port {
        s.push_str(&format!(":{p}"));
    }
    if let Some(j) = &h.proxy_jump {
        s.push_str(&format!(" · {}", tf("경유 서버 {0}", &[j])));
    }
    if !h.forwards.is_empty() {
        s.push_str(&format!(" · {}", tf("터널 {0}", &[&h.forwards.join(", ")])));
    }
    s
}

impl Summary {
    /// Only the numbers.
    fn count(p: &Payload) -> Self {
        Self {
            hosts: p.hosts.len(),
            keys: p.keys.len(),
            profiles: p.ai.profiles.len(),
            passwords: p.passwords.len() + p.keys.iter().filter(|k| k.passphrase.is_some()).count(),
            api_keys: p.api_keys.len(),
            ..Self::default()
        }
    }

    /// What restoring `p` would do to `app`.
    fn of(p: &Payload, app: &CoShell) -> Self {
        let changes = |k: &&crate::backup::KeyItem| {
            // Upper and lower case are one file on macOS and Windows.
            let mine = app.keys.iter().find(|x| x.managed && x.name.to_lowercase() == k.name.to_lowercase());
            mine.is_some_and(|x| std::fs::read_to_string(&x.path).is_ok_and(|text| text.trim() != k.private.trim()))
        };
        let (after, config) = config_after(p, app);
        let changed = |h: &&HostDef| match app.host_store.get(&h.alias) {
            Some(x) => after.get(&h.alias) != Some(x),
            // Not ours, but in ~/.ssh/config here: would it still connect to the same place?
            None => app.user_config_entry(&h.alias).is_some_and(|now| now != config.entry(&h.alias)),
        };
        let mut replaced: Vec<&str> = p.hosts.iter().filter(changed).map(|h| h.alias.as_str()).collect();
        // Names are matched as ssh does, upper and lower case alike: `PROD` is about `prod` too.
        for h in app.hosts.iter().filter(|h| app.config.entry(&h.alias) != config.entry(&h.alias)) {
            if !replaced.contains(&h.alias.as_str()) {
                replaced.push(&h.alias);
            }
        }
        let listed = config.aliases();
        Self {
            replaced: replaced.into_iter().map(|a| app.display_of(a)).collect(),
            connections: p.hosts.iter().filter(|h| h.is_definition() && app.host_store.get(&h.alias) != Some(h)).map(connection).collect(),
            tunnels: open_tunnels(p, app).iter().map(|(a, f)| format!("{a}: {}:{f}", f.kind())).collect(),
            moved_profiles: backup::moved_profiles(&app.ai.store, p)
                .filter(|m| app.ai.store.profiles.iter().any(|x| x.id == m.id))
                .map(|m| format!("{} → {}", m.name, m.base_url))
                .collect(),
            replaced_keys: p.keys.iter().filter(changes).map(|k| k.name.clone()).collect(),
            unlisted: p.hosts.iter().filter(|h| !listed.contains(&h.alias)).map(|h| h.display().to_string()).collect(),
            ..Self::count(p)
        }
    }

    /// `서버 3개 · SSH 키 1개 · …`
    pub fn counts(&self) -> String {
        tf("서버 {0}개 · SSH 키 {1}개 · AI 프로필 {2}개 · 비밀번호 {3}개 · API 키 {4}개", &[&self.hosts, &self.keys, &self.profiles, &self.passwords, &self.api_keys])
    }
}

pub(super) async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

impl CoShell {
    /// Back to the start; what is still being worked on for the old page is not for the next one.
    pub(super) fn reset_backup(&mut self) {
        self.backup = BackupPage::Idle;
        self.backup_seq += 1;
        self.sync.page = SyncPage::Idle;
    }

    /// Everything a backup needs, as it is now.
    pub(crate) fn backup_source(&mut self) -> Source {
        self.refresh_keys();
        let mut accounts: Vec<String> = Vec::new();
        for h in &self.hosts {
            // Every hop: a jump host may be on no list of its own.
            for hop in self.config.resolve(&h.alias, &self.user).into_iter().flatten() {
                let account = conn::password_key(&hop);
                if !accounts.contains(&account) {
                    accounts.push(account);
                }
            }
        }
        let api_ids = self.ai.store.profiles.iter().map(|p| p.id.clone()).collect();
        Source { settings: self.settings.clone(), hosts: self.host_store.hosts.clone(), ai: self.ai.store.clone(), accounts, api_ids, keys: self.keys.clone(), home: self.home.clone() }
    }

    pub(super) fn update_backup(&mut self, m: Message) -> Task<Message> {
        let seq = self.backup_seq;
        match m {
            Message::BackupMake => {
                self.backup = BackupPage::Make { password: Default::default(), again: Default::default(), busy: false, error: None };
            }
            Message::BackupCancel => self.reset_backup(),
            Message::BackupPassword(v) => {
                if let BackupPage::Make { password, busy: false, error, .. } | BackupPage::Open { password, busy: false, error, .. } = &mut self.backup {
                    (*password, *error) = (Zeroizing::new(v), None);
                }
            }
            Message::BackupAgain(v) => {
                if let BackupPage::Make { again, busy: false, error, .. } = &mut self.backup {
                    (*again, *error) = (Zeroizing::new(v), None);
                }
            }
            Message::BackupSave => return self.make_backup(),
            Message::BackupSaved(from, result) => self.backup_saved(from, result),
            Message::BackupPick => {
                return Task::perform(async { Some(rfd::AsyncFileDialog::new().pick_file().await?.path().to_path_buf()) }, move |f| Message::BackupPicked(seq, f));
            }
            Message::BackupPicked(from, Some(file)) if from == seq && matches!(self.backup, BackupPage::Idle) => {
                self.backup = BackupPage::Open { file, password: Default::default(), busy: false, error: None };
            }
            Message::BackupOpen => {
                let BackupPage::Open { file, password, busy, error } = &mut self.backup else { return Task::none() };
                if *busy || password.is_empty() {
                    return Task::none();
                }
                (*busy, *error) = (true, None);
                let (file, password) = (file.clone(), password.clone());
                let work = off_thread(move || backup::open(&backup::read_file(&file)?, &password).map(Arc::new));
                return Task::perform(work, move |r| Message::BackupOpened(seq, r));
            }
            Message::BackupOpened(from, result) if from == seq => {
                self.refresh_keys();
                let summary = result.as_ref().ok().map(|p| Summary::of(p, self));
                let BackupPage::Open { password, busy, error, .. } = &mut self.backup else { return Task::none() };
                *busy = false;
                match result {
                    Ok(payload) => {
                        let summary = summary.unwrap_or_default();
                        self.backup = BackupPage::Confirm { payload, password: password.clone(), summary, tunnels: false, busy: false, error: None };
                    }
                    Err(e) => *error = Some(e),
                }
            }
            Message::BackupTunnels(on) => {
                if let BackupPage::Confirm { tunnels, busy: false, .. } = &mut self.backup {
                    *tunnels = on;
                }
            }
            Message::BackupApply => return self.restore_backup(),
            Message::BackupApplied(from, result) => return self.backup_applied(from, result),
            _ => {}
        }
        Task::none()
    }

    fn make_backup(&mut self) -> Task<Message> {
        let BackupPage::Make { password, again, busy, error } = &mut self.backup else { return Task::none() };
        if *busy {
            return Task::none();
        }
        let checked = backup::check_password(password).and_then(|()| if password == again { Ok(()) } else { Err(tr("암호가 서로 다릅니다").into()) });
        if let Err(e) = checked {
            *error = Some(e);
            return Task::none();
        }
        (*busy, *error) = (true, None);
        let password = password.clone();
        let source = self.backup_source();
        let (passwords, api, seq) = (self.passwords.clone(), self.ai.secrets(), self.backup_seq);
        let work = async move {
            let Some(to) = rfd::AsyncFileDialog::new().set_file_name(format!("CoShell.{}", backup::EXT)).save_file().await else { return Ok(None) };
            let to = to.path().to_path_buf();
            off_thread(move || {
                let (payload, unread) = backup::collect(&source, passwords.as_ref(), api.as_ref())?;
                backup::write_file(&to, &backup::seal(&payload, &password)?)?;
                Ok(Some(Summary { unread: unread.len(), ..Summary::count(&payload) }))
            })
            .await
        };
        Task::perform(work, move |r| Message::BackupSaved(seq, r))
    }

    fn backup_saved(&mut self, from: u64, result: Result<Option<Summary>, String>) {
        let page = match &mut self.backup {
            BackupPage::Make { busy, error, .. } if from == self.backup_seq => Some((busy, error)),
            _ => None,
        };
        match (result, page) {
            (Ok(Some(s)), page) => {
                self.notice = Some(tf("백업했습니다: {0}", &[&s.counts()]));
                if let (Some(n), true) = (&mut self.notice, s.unread > 0) {
                    n.push_str(" · ");
                    n.push_str(&tf("키체인에서 읽지 못한 항목 {0}개는 빠졌습니다", &[&s.unread]));
                }
                if page.is_some() {
                    self.reset_backup();
                }
            }
            (Ok(None), Some((busy, _))) => *busy = false,
            (Err(e), Some((busy, error))) => (*busy, *error) = (false, Some(e)),
            (Err(e), None) => self.notice = Some(tf("백업하지 못했습니다: {0}", &[&e])),
            (Ok(None), None) => {}
        }
    }

    fn restore_backup(&mut self) -> Task<Message> {
        let dir = self.hosts_path.as_deref().and_then(Path::parent).map(Path::to_path_buf);
        let trimmed = match &self.backup {
            BackupPage::Confirm { payload, tunnels: false, .. } => Some(Arc::new(without_open_tunnels(payload, self))),
            _ => None,
        };
        let BackupPage::Confirm { payload, password, busy, error, .. } = &mut self.backup else { return Task::none() };
        if *busy {
            return Task::none();
        }
        let Some(dir) = dir else {
            *error = Some(tr("HOME을 알 수 없어 설정을 저장할 수 없습니다").into());
            return Task::none();
        };
        (*busy, *error) = (true, None);
        let (payload, password) = (trimmed.unwrap_or_else(|| payload.clone()), password.clone());
        let source = self.backup_source();
        let (passwords, api, seq) = (self.passwords.clone(), self.ai.secrets(), self.backup_seq);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let work = off_thread(move || backup::restore(&source, &payload, &password, &dir, now, passwords.as_ref(), api.as_ref()));
        Task::perform(work, move |r| Message::BackupApplied(seq, r))
    }

    /// The secrets are in place (or nothing is). Whatever page is open now, the rest must follow.
    fn backup_applied(&mut self, from: u64, result: Result<(Arc<Payload>, Vec<String>), String>) -> Task<Message> {
        let (payload, failed) = match result {
            Ok(done) => done,
            Err(e) => {
                match &mut self.backup {
                    BackupPage::Confirm { busy, error, .. } if from == self.backup_seq => (*busy, *error) = (false, Some(e)),
                    _ => self.notice = Some(tf("복구하지 못했습니다: {0}", &[&e])),
                }
                return Task::none();
            }
        };
        // Each step below leaves a notice if it cannot save.
        let mut problems = failed;
        self.notice = None;
        self.host_store.merge(payload.hosts.clone());
        let _ = self.persist_hosts(None);
        problems.extend(self.notice.take());
        self.retag_tabs(|alias| payload.hosts.iter().any(|h| h.alias == alias));
        self.settings = self.settings.restored_from(&payload.settings);
        self.apply_settings();
        self.persist_settings();
        problems.extend(self.notice.take());
        problems.extend(self.ai.merge(payload.ai.clone()).err());
        self.refresh_keys();
        self.close_settings();
        self.notice = Some(if problems.is_empty() {
            tr("백업을 복구했습니다").into()
        } else {
            tf("복구했지만 저장하지 못한 것이 있습니다: {0}", &[&problems.join(" · ")])
        });
        Task::batch([self.focus_terminal(), crate::glass::apply()])
    }
}
