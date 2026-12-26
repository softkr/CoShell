//! Keeping computers in step through a folder that something else (iCloud Drive, Dropbox,
//! Syncthing …) already copies between them.
//!
//! Everything shared is a map of small items (a server, one setting, a password), each with the
//! time it last changed and which computer changed it. A computer writes only its own file in
//! the folder and reads the others', so two of them never write the same one; the later change
//! of an item wins. Files are encrypted with the link code ([`crate::backup`] has the format).
//!
//! One exchange: [`Job::plan`] finds what changed here, takes in what changed elsewhere and
//! stores its secrets; [`Plan::apply`] gives the servers, settings and profiles to the app; once
//! those are saved [`Plan::commit`] records it. Recorded last, so that being stopped on the way
//! never makes an old value look like a new change.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use aes_gcm::aead::Generate;
use coshell_ai::{Profile, ProfileStore, SecretStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::backup::{self, Payload, Source};
use crate::conn::passphrase_key;
use crate::hosts::{HostDef, HostStore};
use crate::i18n::{tf, tr};
use crate::keys::{display_path, expand};
use crate::settings::Settings;

const MAGIC: &[u8; 10] = b"COSHELLSYN";
/// The app's own folder in the shared one, and its files' extension.
const SUBDIR: &str = "CoShell";
const EXT: &str = "coshell-sync";
/// What this computer last agreed on, next to hosts.toml.
const STATE: &str = "state.coshell-sync";
const CONFIG: &str = "sync.toml";
/// What an exchange was about to store here: what is found of it later is no change of ours.
const PENDING: &str = "pending.coshell-sync";
/// Held by the one running CoShell that exchanges.
const LOCK: &str = "sync.lock";
/// Keychain service of the link code, and its account.
pub const SERVICE: &str = "CoShell Sync";
pub const CODE: &str = "code";
/// Backups made before another computer's changes replace something here.
const SAFETY_PREFIX: &str = "before-sync-";
const SAFETY_KEPT: usize = 10;
/// Settings that are each computer's own ([`Settings::restored_from`]).
const LOCAL: [&str; 5] = ["window", "sidebar_open", "sidebar_width", "statusbar_open", "ai_auto"];
/// Stands for the folder of imported keys in a server's key path.
const KEY_REF: &str = "coshell-key:";

// ------------------------------------------------------------------ link code

/// Letters that are not mistaken for each other (Crockford's base 32).
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 128 bits, then two letters that catch a slip.
const CODE_LETTERS: usize = 26;

fn letters(bits: u128, n: usize) -> String {
    (0..n).rev().map(|i| char::from(LETTERS[(bits >> (5 * i)) as usize & 31])).collect()
}

fn check_letters(code: &str) -> String {
    let h = Sha256::digest(code.as_bytes());
    letters(u128::from(u16::from_be_bytes([h[0], h[1]])), 2)
}

/// A new link code: `XXXX-XXXX-…`, seven groups.
pub fn new_code() -> Result<String, String> {
    let bits = u128::from_be_bytes(<[u8; 16]>::try_generate().map_err(|e| e.to_string())?);
    let code = letters(bits, CODE_LETTERS);
    Ok(grouped(&(code.clone() + &check_letters(&code))))
}

fn grouped(code: &str) -> String {
    code.as_bytes().chunks(4).map(String::from_utf8_lossy).collect::<Vec<_>>().join("-")
}

/// The code as [`new_code`] wrote it, however it was typed; `None` if it is not one.
pub fn parse_code(typed: &str) -> Option<String> {
    let code: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    let (code_part, check) = code.split_at_checked(CODE_LETTERS)?;
    (code.bytes().all(|b| LETTERS.contains(&b)) && check == check_letters(code_part)).then(|| grouped(&code))
}

// ---------------------------------------------------------------------- items

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// Milliseconds, but always after everything seen before it.
    pub at: u64,
    /// The computer that made the change; settles a tie.
    pub by: String,
    /// `None`: deleted.
    pub value: Option<Value>,
}

/// By `kind:name`, such as `host:web`.
pub type Items = BTreeMap<String, Item>;
pub type Values = BTreeMap<String, Value>;

#[derive(Serialize, Deserialize)]
struct KeyValue {
    private: String,
    #[serde(default)]
    public: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    passphrase: Option<String>,
}

fn json(v: &impl Serialize) -> Value {
    serde_json::to_value(v).unwrap_or_default()
}

/// Everything shared of `p`, in the form it has on every computer.
pub fn values_of(p: &Payload, keys_dir: &Path, home: &Path) -> Values {
    let mut out = open_values(&p.settings, &p.hosts, &p.ai, keys_dir, home);
    for (kind, list) in [("password", &p.passwords), ("apikey", &p.api_keys)] {
        out.extend(list.iter().map(|s| (format!("{kind}:{}", s.id), Value::from(s.value.as_str()))));
    }
    for k in &p.keys {
        let v = KeyValue { private: k.private.to_string(), public: k.public.clone(), note: k.note.clone(), passphrase: k.passphrase.as_ref().map(|s| s.to_string()) };
        out.insert(format!("key:{}", k.name), json(&v));
    }
    out
}

/// The part that is not secret.
fn open_values(settings: &Settings, hosts: &[HostDef], ai: &ProfileStore, keys_dir: &Path, home: &Path) -> Values {
    let mut out = Values::new();
    if let Value::Object(fields) = json(settings) {
        out.extend(fields.into_iter().filter(|(k, _)| !LOCAL.contains(&k.as_str())).map(|(k, v)| (format!("setting:{k}"), v)));
    }
    for h in hosts {
        let mut h = h.clone();
        if let Some(p) = &mut h.identity_file {
            let path = expand(p, home);
            *p = match path.file_name() {
                Some(name) if path.parent() == Some(keys_dir) => format!("{KEY_REF}{}", name.to_string_lossy()),
                _ => display_path(&path, home),
            };
        }
        // Tags of a `~/.ssh/config` server say nothing about a listed one of the same name.
        out.insert(format!("{}:{}", if h.is_definition() { "host" } else { "tag" }, h.alias), json(&h));
    }
    out.extend(ai.profiles.iter().map(|p| (format!("profile:{}", p.id), json(p))));
    out.insert("ai:active".into(), Value::from(ai.active.as_str()));
    out
}

/// `settings` with one of its shared fields replaced; `None` if this version cannot hold it.
fn with_setting(settings: &Settings, field: &str, v: &Value) -> Option<Settings> {
    let Value::Object(mut all) = json(settings) else { return None };
    if LOCAL.contains(&field) || !all.contains_key(field) {
        return None;
    }
    all.insert(field.into(), v.clone());
    serde_json::from_value::<Settings>(Value::Object(all)).ok().map(Settings::sanitize)
}

/// The value as this version would write it, `None` for one it does not know: that one is
/// passed on untouched.
pub fn normal(key: &str, v: &Value) -> Option<Value> {
    let (kind, name) = key.split_once(':')?;
    match kind {
        "host" | "tag" => serde_json::from_value::<HostDef>(v.clone()).ok().filter(|h| h.alias == name && h.is_definition() == (kind == "host")).map(|h| json(&h)),
        "setting" => json(&with_setting(&Settings::default(), name, v)?).get(name).cloned(),
        "profile" => serde_json::from_value::<Profile>(v.clone()).ok().filter(|p| p.id == name).map(|p| json(&p)),
        "key" => serde_json::from_value::<KeyValue>(v.clone()).ok().filter(|_| crate::keys::check_name(name).is_ok()).map(|k| json(&k)),
        "password" | "apikey" => v.is_string().then(|| v.clone()),
        "ai" => (name == "active" && v.is_string()).then(|| v.clone()),
        _ => None,
    }
}

/// `last` with what has changed here since, each `at` its time. What could not be read
/// (`unread`) and what this version does not know, by name or by value, has not changed; a
/// setting is never deleted.
pub fn stamp(last: &Items, now: &Values, unread: &BTreeSet<String>, at: &dyn Fn(&str) -> u64, me: &str) -> Items {
    let shared = |k: &str| last.get(k).and_then(|i| i.value.as_ref());
    let known = |k: &str| shared(k).and_then(|v| normal(k, v));
    let mut out = last.clone();
    for (k, v) in now {
        let before = known(k);
        if before.as_ref() != Some(v) && (before.is_some() || shared(k).is_none()) {
            out.insert(k.clone(), Item { at: at(k), by: me.into(), value: Some(v.clone()) });
        }
    }
    for k in last.keys().filter(|k| !now.contains_key(*k) && !unread.contains(*k) && !k.starts_with("setting:")) {
        if known(k).is_some() {
            out.insert(k.clone(), Item { at: at(k), by: me.into(), value: None });
        }
    }
    out
}

/// Take into `last` what later items of `seen` say, where it is as they say here already:
/// brought by an exchange that did not get to its end, or done the same elsewhere.
fn catch_up(last: &mut Items, seen: &Items, here: &Values, unread: &BTreeSet<String>) {
    for (k, i) in seen {
        let as_said = match &i.value {
            None => !here.contains_key(k),
            Some(v) => here.contains_key(k) && normal(k, v).as_ref() == here.get(k),
        };
        if as_said && !unread.contains(k) && last.get(k).is_none_or(|l| (i.at, &i.by) > (l.at, &l.by)) {
            last.insert(k.clone(), i.clone());
        }
    }
}

/// The first exchange of a computer: what is shared stands, what only it has is added, even if
/// that was once deleted elsewhere.
pub fn join(shared: &Items, now: &Values, at: u64, me: &str) -> Items {
    let mut out = shared.clone();
    for (k, v) in now {
        if shared.get(k).is_none_or(|i| i.value.is_none()) {
            out.insert(k.clone(), Item { at, by: me.into(), value: Some(v.clone()) });
        }
    }
    out
}

/// The later of each item. The same on every computer, whatever the order.
pub fn merge(into: &mut Items, other: &Items) {
    for (k, theirs) in other {
        if into.get(k).is_none_or(|mine| (theirs.at, &theirs.by) > (mine.at, &mine.by)) {
            into.insert(k.clone(), theirs.clone());
        }
    }
}

// ---------------------------------------------------------------------- files

/// `sync.toml`: this computer's side of it. Never shared.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub folder: PathBuf,
    /// This computer's name in the folder (random).
    pub computer: String,
    /// The next exchange is as the first one: something here was lost, not deleted.
    #[serde(default)]
    pub rejoin: bool,
}

impl Config {
    pub fn new(folder: PathBuf) -> Result<Self, String> {
        let id = <[u8; 16]>::try_generate().map_err(|e| e.to_string())?;
        Ok(Self { folder, computer: letters(u128::from_be_bytes(id), 16), rejoin: true })
    }

    pub fn load(dir: &Path) -> Result<Option<Self>, String> {
        match std::fs::read_to_string(dir.join(CONFIG)) {
            Ok(t) => toml::from_str(&t).map(Some).map_err(|e| format!("{CONFIG}: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{CONFIG}: {e}")),
        }
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        backup::write_file(&dir.join(CONFIG), toml::to_string_pretty(self).map_err(|e| e.to_string())?.as_bytes())
    }

    fn file(&self) -> PathBuf {
        self.folder.join(SUBDIR).join(format!("{}.{EXT}", self.computer))
    }

    /// Stop: nothing of this computer stays in the folder. What cannot be removed does not
    /// keep the rest, first of all the file that turns sync on.
    pub fn leave(&self, dir: &Path) -> Result<(), String> {
        let mut left = Ok(());
        for f in [dir.join(CONFIG), dir.join(STATE), dir.join(PENDING), self.file()] {
            match std::fs::remove_file(&f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => left = Err(format!("{}: {e}", f.display())),
                _ => {}
            }
        }
        left
    }
}

/// The right to exchange for this computer, for as long as the file is kept open; `None` while
/// another running CoShell has it.
pub fn take_lock(dir: &Path) -> Result<Option<File>, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let file = File::options().create(true).truncate(false).write(true).open(dir.join(LOCK)).map_err(|e| format!("{LOCK}: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(format!("{LOCK}: {e}")),
    }
}

/// Missing, or without anything in it: the app always writes something.
pub fn is_lost(file: &Path) -> bool {
    match std::fs::read(file) {
        Ok(t) => t.trim_ascii().is_empty(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// The backups made before another computer's changes. The link code opens them.
fn undo_files(dir: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(dir.join("backups")).into_iter().flatten().flatten();
    all.filter(|e| e.file_name().to_string_lossy().starts_with(SAFETY_PREFIX)).map(|e| e.path()).collect()
}

pub fn has_undo_files(dir: &Path) -> bool {
    !undo_files(dir).is_empty()
}

/// The code changes: the backups made so far open with the new one.
pub fn recode_undo_files(dir: &Path, old: &str, new: &str) -> Result<(), String> {
    for f in undo_files(dir) {
        // One that does not open has another password already.
        if let Ok(kept) = backup::open(&backup::read_file(&f)?, old) {
            backup::write_file(&f, &backup::seal(&kept, new)?)?;
        }
    }
    Ok(())
}

/// The folder to use when `picked` was picked: not CoShell's own one inside it.
pub fn shared_root(picked: PathBuf) -> PathBuf {
    match picked.parent() {
        Some(up) if picked.file_name().is_some_and(|n| n == SUBDIR) && shared_exists(up) => up.into(),
        _ => picked,
    }
}

/// The computers' files, and how many are not on this disk yet (iCloud leaves a stand-in,
/// `.<name>.icloud`).
fn shared_files(folder: &Path) -> (Vec<PathBuf>, usize) {
    let all = || std::fs::read_dir(folder.join(SUBDIR)).into_iter().flatten().flatten().map(|e| e.path());
    let mut files: Vec<_> = all().filter(|p| p.extension().is_some_and(|x| x == EXT)).collect();
    files.sort();
    let away = all().filter(|p| p.to_string_lossy().ends_with(&format!(".{EXT}.icloud"))).count();
    (files, away)
}

/// Whether a computer already shares through `folder`.
pub fn shared_exists(folder: &Path) -> bool {
    let (files, away) = shared_files(folder);
    !files.is_empty() || away > 0
}

fn read_items(path: &Path, code: &str) -> Result<Items, String> {
    let text = backup::unlock(MAGIC, &backup::read_file(path)?, code)?;
    serde_json::from_slice(&text).map_err(|e| e.to_string())
}

fn write_items(path: &Path, code: &str, items: &Items) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let text = Zeroizing::new(serde_json::to_vec(items).map_err(|e| e.to_string())?);
    backup::write_file(path, &backup::lock(MAGIC, &text, code)?)
}

/// Whether `code` opens what is in `folder`.
pub fn check_code(folder: &Path, code: &str) -> Result<(), String> {
    let (files, _) = shared_files(folder);
    if files.is_empty() {
        return Err(tr("동기화 파일을 아직 내려받는 중입니다. 잠시 뒤 다시 시도하세요").into());
    }
    if files.iter().any(|f| read_items(f, code).is_ok()) { Ok(()) } else { Err(tr("이 폴더의 연결 코드가 아닙니다").into()) }
}

/// Names, sizes and times of the files that matter: cheap to look at, different after any change.
pub type Print = Vec<(PathBuf, u64, Option<SystemTime>)>;

pub fn print(folder: &Path, dir: &Path) -> Result<Print, String> {
    if !folder.is_dir() {
        return Err(tf("공유 폴더를 찾을 수 없습니다: {0}", &[&folder.display()]));
    }
    let mut out: Print = [folder.join(SUBDIR), dir.join("keys")]
        .iter()
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .filter_map(|e| e.metadata().ok().map(|m| (e.path(), m.len(), m.modified().ok())))
        .collect();
    out.sort();
    Ok(out)
}

/// A keychain that counts its changes, so that they are noticed without reading it.
pub struct Watched {
    pub inner: Arc<dyn SecretStore>,
    pub changes: Arc<AtomicU64>,
}

impl SecretStore for Watched {
    fn get(&self, id: &str) -> Option<Zeroizing<String>> {
        self.inner.get(id)
    }
    fn read(&self, id: &str) -> Result<Option<Zeroizing<String>>, String> {
        self.inner.read(id)
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        self.changes.fetch_add(1, Ordering::Relaxed);
        self.inner.set(id, secret)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.changes.fetch_add(1, Ordering::Relaxed);
        self.inner.delete(id)
    }
}

// --------------------------------------------------------------- one exchange

/// What an exchange starts from. Not for the UI thread: it reads the keychain.
pub struct Job {
    pub config: Config,
    /// Where hosts.toml is.
    pub dir: PathBuf,
    pub source: Source,
    pub passwords: Arc<dyn SecretStore>,
    pub api: Arc<dyn SecretStore>,
    /// Holds the link code.
    pub store: Arc<dyn SecretStore>,
    /// Servers of this computer's own `~/.ssh/config`: none of the same name is put over them.
    pub own: BTreeSet<String>,
    /// Milliseconds since 1970.
    pub now: u64,
}

/// An exchange under way: secrets are stored, the rest is for the app to take.
#[derive(Clone)]
pub struct Plan {
    config: Config,
    dir: PathBuf,
    home: PathBuf,
    code: Zeroizing<String>,
    /// What all computers should hold.
    items: Items,
    /// What this one last recorded (empty when it joins): put back for what did not work out.
    last: Items,
    recorded: bool,
    published: bool,
    /// What was here when it was read.
    here: Values,
    changes: Vec<(String, Option<Value>)>,
    pub computers: usize,
    /// Something was left for a later exchange.
    pub problem: Option<String>,
}

/// It travels in messages, which are printed when debugging: never its contents.
impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Plan(..)")
    }
}

fn hold(items: &mut Items, last: &Items, key: &str) {
    match last.get(key) {
        Some(i) => items.insert(key.into(), i.clone()),
        None => items.remove(key),
    };
}

impl Job {
    /// When `key` was changed here, as well as can be told: its file's time, or now.
    fn edited(&self, key: &str) -> u64 {
        let file = match key.split_once(':') {
            Some(("host" | "tag", _)) => "hosts.toml".into(),
            Some(("setting", _)) => "settings.toml".into(),
            Some(("profile" | "ai", _)) => "ai.toml".into(),
            Some(("key", name)) => format!("keys/{name}"),
            _ => return self.now,
        };
        let time = std::fs::metadata(self.dir.join(file)).and_then(|m| m.modified()).ok();
        time.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(self.now, |d| (d.as_millis() as u64).min(self.now))
    }

    pub fn plan(mut self) -> Result<Plan, String> {
        if !self.config.folder.is_dir() {
            return Err(tf("공유 폴더를 찾을 수 없습니다: {0}", &[&self.config.folder.display()]));
        }
        let code = self.store.read(CODE)?.ok_or_else(|| tr("이 컴퓨터에 연결 코드가 없습니다. 동기화를 껐다가 다시 켜세요").to_string())?;
        let recorded = read_items(&self.dir.join(STATE), &code).ok();
        let joins = self.config.rejoin || recorded.is_none();

        let mut shared = Items::new();
        let (files, mut unopened) = shared_files(&self.config.folder);
        let (mine, mut computers, mut published) = (self.config.file(), 1, None);
        for f in files {
            match read_items(&f, &code) {
                Ok(items) => {
                    merge(&mut shared, &items);
                    if f == mine {
                        published = Some(items);
                    } else {
                        computers += 1;
                    }
                }
                Err(_) => unopened += 1,
            }
        }
        let mut problems = Vec::new();
        if unopened > 0 {
            problems.push(tf("열지 못한 동기화 파일 {0}개: 아직 내려받는 중이거나 연결 코드가 다른 컴퓨터입니다", &[&unopened]));
        }

        // Accounts any computer has something for, also those of servers no longer listed.
        for key in recorded.iter().flat_map(Items::keys).chain(shared.keys()) {
            let (ids, id) = match key.split_once(':') {
                Some(("password", id)) => (&mut self.source.accounts, id),
                Some(("apikey", id)) => (&mut self.source.api_ids, id),
                _ => continue,
            };
            if !ids.iter().any(|x| x == id) {
                ids.push(id.into());
            }
        }
        let keys_dir = self.dir.join("keys");
        let home = self.source.home.clone();
        self.source.keys = crate::keys::discover(&home, Some(&keys_dir));
        let (payload, not_given) = backup::collect(&self.source, self.passwords.as_ref(), self.api.as_ref())?;
        let mut here = values_of(&payload, &keys_dir, &home);

        // Not read is not deleted.
        let mut unread = BTreeSet::new();
        for id in &not_given {
            unread.extend([format!("password:{id}"), format!("apikey:{id}")]);
            unread.extend(payload.keys.iter().filter(|k| *id == passphrase_key(&keys_dir.join(&k.name))).map(|k| format!("key:{}", k.name)));
        }
        here.retain(|k, _| !unread.contains(k));
        for key in recorded.iter().flat_map(Items::keys).chain(shared.keys()) {
            if let Some(name) = key.strip_prefix("key:")
                && !here.contains_key(key)
                && (keys_dir.join(name).exists() || (keys_dir.exists() && std::fs::read_dir(&keys_dir).is_err()))
            {
                unread.insert(key.clone());
            }
        }
        if !not_given.is_empty() {
            problems.push(tf("키체인에서 {0}개 항목을 읽지 못해 그대로 두었습니다", &[&not_given.len()]));
        }

        // A server is listed here or only tagged, not both: the other kind is not deleted.
        for key in recorded.iter().flat_map(Items::keys).chain(shared.keys()) {
            if let Some(alias) = key.strip_prefix("tag:")
                && here.contains_key(&format!("host:{alias}"))
            {
                unread.insert(key.clone());
            }
        }

        let latest = |items: &Items| items.values().map(|i| i.at).max().unwrap_or(0).saturating_add(1);
        let mut last = Items::new();
        let mut items = if joins {
            join(&shared, &here, self.now.max(latest(&shared)), &self.config.computer)
        } else {
            last = recorded.clone().unwrap_or_default();
            // The whole folder of keys gone is a loss; they come back.
            if !keys_dir.exists() {
                last.retain(|k, _| !k.starts_with("key:"));
            }
            if let Ok(pending) = read_items(&self.dir.join(PENDING), &code) {
                catch_up(&mut last, &pending, &here, &unread);
            }
            catch_up(&mut last, &shared, &here, &unread);
            let after = latest(&last);
            stamp(&last, &here, &unread, &|k| self.edited(k).max(after), &self.config.computer)
        };
        merge(&mut items, &shared);

        let mut changes = Vec::new();
        for (k, i) in items.clone() {
            let want = match &i.value {
                None => None,
                Some(v) => match normal(&k, v) {
                    Some(v) => Some(v),
                    None => continue,
                },
            };
            if want.as_ref() == here.get(&k) || (want.is_none() && k.starts_with("setting:")) {
                continue;
            }
            let not_ours = match k.split_once(':') {
                Some(("host", alias)) => !here.contains_key(&k) && self.own.contains(alias),
                Some(("tag", alias)) => !self.own.contains(alias) && items.get(&format!("host:{alias}")).is_some_and(|i| i.value.is_some()),
                _ => false,
            };
            if not_ours || unread.contains(&k) {
                hold(&mut items, &last, &k);
            } else {
                changes.push((k, want));
            }
        }

        if changes.iter().any(|(k, _)| here.contains_key(k) && !k.starts_with("setting:") && k != "ai:active") {
            let file = backup::seal(&payload, &code)?;
            backup::save_kept(&self.dir.join("backups"), SAFETY_PREFIX, SAFETY_KEPT, &file, self.now / 1000).map_err(|e| tf("지금 상태를 백업하지 못해 동기화를 멈췄습니다: {0}", &[&e]))?;
        }
        if !changes.is_empty() {
            write_items(&self.dir.join(PENDING), &code, &items)?;
        }
        changes.retain(|(k, v)| match self.store_secret(k, v.as_ref(), here.get(k), &keys_dir) {
            None => true,
            // Changed by the user just now: that is the later change.
            Some(Ok(false)) => {
                hold(&mut items, &last, k);
                false
            }
            Some(Ok(true)) => false,
            Some(Err(e)) => {
                hold(&mut items, &last, k);
                problems.push(tf("저장하지 못했습니다: {0} ({1})", &[&k.split_once(':').map_or("", |x| x.1), &e]));
                false
            }
        });
        Ok(Plan {
            recorded: recorded.as_ref() == Some(&items),
            published: published.as_ref() == Some(&items),
            config: self.config,
            dir: self.dir,
            home,
            code,
            items,
            last,
            here,
            changes,
            computers,
            problem: (!problems.is_empty()).then(|| problems.join(" · ")),
        })
    }

    /// `None` for what is not a secret; `false` if it is no longer the one read (`was`).
    fn store_secret(&self, key: &str, v: Option<&Value>, was: Option<&Value>, keys_dir: &Path) -> Option<Result<bool, String>> {
        let put = |store: &dyn SecretStore, id: &str| {
            if store.read(id)?.as_ref().map(|s| s.as_str()) != was.and_then(Value::as_str) {
                return Ok(false);
            }
            match v.and_then(Value::as_str) {
                Some(s) => store.set(id, s),
                None => store.delete(id),
            }
            .map(|()| true)
        };
        Some(match key.split_once(':')? {
            ("password", id) => put(self.passwords.as_ref(), id),
            ("apikey", id) => put(self.api.as_ref(), id),
            ("key", name) => self.store_key(&keys_dir.join(name), name, v).map(|()| true),
            _ => return None,
        })
    }

    fn store_key(&self, path: &Path, name: &str, v: Option<&Value>) -> Result<(), String> {
        let account = passphrase_key(path);
        let Some(v) = v else {
            crate::keys::delete(path)?;
            return self.passwords.delete(&account);
        };
        let k: KeyValue = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
        let dir = path.parent().unwrap_or(path);
        // The passphrase first: a key without the one it needs would look like a change made here.
        let set = |p: Option<&str>| match p {
            Some(p) => self.passwords.set(&account, p),
            None => self.passwords.delete(&account),
        };
        let was = self.passwords.read(&account)?;
        set(k.passphrase.as_deref())?;
        crate::keys::replace(dir, name, &k.private, k.public.as_deref(), k.note.as_deref()).map(drop).inspect_err(|_| {
            let _ = set(was.as_ref().map(|s| s.as_str()));
        })
    }
}

/// The app's state after an exchange.
pub struct Applied {
    pub settings: Settings,
    pub hosts: HostStore,
    pub ai: ProfileStore,
}

impl Plan {
    /// What the app should hold now. Anything the user changed since the plan began is left for
    /// the next exchange, where it is the later change.
    pub fn apply(&mut self, settings: &Settings, hosts: &HostStore, ai: &ProfileStore) -> Applied {
        let keys_dir = self.dir.join("keys");
        let now = open_values(settings, &hosts.hosts, ai, &keys_dir, &self.home);
        let mut out = Applied { settings: settings.clone(), hosts: hosts.clone(), ai: ai.clone() };
        let mut active = None;
        for (k, v) in std::mem::take(&mut self.changes) {
            let (kind, name) = k.split_once(':').unwrap_or_default();
            let done = now.get(&k) == self.here.get(&k)
                && match (kind, v) {
                    ("host" | "tag", None) => {
                        out.hosts.remove(name);
                        true
                    }
                    ("host" | "tag", Some(v)) => serde_json::from_value::<HostDef>(v).is_ok_and(|mut h| {
                        if let Some(p) = &mut h.identity_file
                            && let Some(key) = p.strip_prefix(KEY_REF).filter(|key| crate::keys::check_name(key).is_ok())
                        {
                            *p = display_path(&keys_dir.join(key), &self.home);
                        }
                        out.hosts.merge(vec![h]);
                        true
                    }),
                    ("setting", Some(v)) => with_setting(&out.settings, name, &v).map(|s| out.settings = s).is_some(),
                    ("profile", None) => {
                        out.ai.profiles.retain(|p| p.id != name);
                        true
                    }
                    ("profile", Some(v)) => serde_json::from_value::<Profile>(v).is_ok_and(|p| {
                        let active = out.ai.active.clone();
                        out.ai.merge(ProfileStore { active, profiles: vec![p] });
                        true
                    }),
                    ("ai", Some(v)) => {
                        active = v.as_str().map(String::from);
                        true
                    }
                    _ => false,
                };
            if !done {
                hold(&mut self.items, &self.last, &k);
                (self.recorded, self.published) = (false, false);
            }
        }
        if out.ai.profiles.is_empty() {
            out.ai = ProfileStore::default();
        }
        if let Some(a) = active {
            out.ai.active = a;
        }
        out
    }

    /// Record it, for the other computers and for the next exchange. The app's own files must
    /// be saved by now.
    pub fn commit(mut self) -> Result<(), String> {
        // Turned off since: stays off.
        if Config::load(&self.dir)?.is_none_or(|c| c.computer != self.config.computer) {
            return Ok(());
        }
        // Gone since (a drive taken out): not to be made anew in its place.
        print(&self.config.folder, &self.dir)?;
        if !self.published {
            write_items(&self.config.file(), &self.code, &self.items)?;
        }
        if !self.recorded {
            write_items(&self.dir.join(STATE), &self.code, &self.items)?;
        }
        let _ = std::fs::remove_file(self.dir.join(PENDING));
        if self.config.rejoin {
            self.config.rejoin = false;
            self.config.save(&self.dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(at: u64, by: &str, value: Option<Value>) -> Item {
        Item { at, by: by.into(), value }
    }

    fn values(list: &[(&str, Value)]) -> Values {
        list.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    fn payload(hosts: Vec<HostDef>, settings: Settings) -> Payload {
        Payload { settings, hosts, ai: ProfileStore::default(), passwords: Vec::new(), api_keys: Vec::new(), keys: Vec::new() }
    }

    #[test]
    fn a_code_survives_retyping_and_catches_a_slip() {
        let code = new_code().unwrap();
        assert_eq!((code.len(), code.matches('-').count()), (34, 6), "{code}");
        assert_ne!(code, new_code().unwrap());
        assert_eq!(parse_code(&code).as_ref(), Some(&code));
        let sloppy = format!("  {} ", code.to_lowercase().replace('-', " ").replace('0', "o").replace('1', "l"));
        assert_eq!(parse_code(&sloppy).as_ref(), Some(&code));
        for i in (0..code.len()).filter(|i| code.as_bytes()[*i] != b'-') {
            let mut typo = code.clone().into_bytes();
            typo[i] = if typo[i] == b'7' { b'8' } else { b'7' };
            // The check letters catch all but one slip in a thousand; the file refuses those.
            let typo = String::from_utf8(typo).unwrap();
            assert_ne!(parse_code(&typo).as_ref(), Some(&code));
        }
        for bad in ["", "ABCD", &code[..33], &format!("{code}A"), "비밀번호-비밀번호"] {
            assert_eq!(parse_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn merging_gives_the_same_whatever_the_order() {
        let a: Items = [("x".into(), item(5, "a", Some(json!(1)))), ("y".into(), item(3, "a", Some(json!(1))))].into();
        let b: Items = [("x".into(), item(5, "b", Some(json!(2)))), ("y".into(), item(4, "b", None)), ("z".into(), item(1, "b", Some(json!(3))))].into();
        let (mut ab, mut ba) = (a.clone(), b.clone());
        merge(&mut ab, &b);
        merge(&mut ba, &a);
        assert_eq!(ab, ba);
        assert_eq!((ab["x"].value.clone(), ab["y"].value.clone(), ab["z"].value.clone()), (Some(json!(2)), None, Some(json!(3))));
    }

    #[test]
    fn only_what_changed_here_gets_a_new_time() {
        let last: Items = [
            ("password:a".into(), item(1, "b", Some(json!("1")))),
            ("password:b".into(), item(1, "b", Some(json!("2")))),
            ("password:gone".into(), item(1, "b", Some(json!("3")))),
            ("password:locked".into(), item(1, "b", Some(json!("4")))),
            // From a newer version: not for this one to touch.
            ("theme:x".into(), item(1, "b", Some(json!("?")))),
            ("setting:hologram".into(), item(1, "b", Some(json!(true)))),
            ("setting:scheme".into(), item(1, "b", Some(json!("neon")))),
        ]
        .into();
        let now = values(&[("password:a", json!("1")), ("password:b", json!("changed")), ("password:new", json!("5")), ("setting:scheme", json!("dark"))]);
        let got = stamp(&last, &now, &["password:locked".to_string()].into(), &|_| 9, "me");
        assert_eq!(got["password:a"], last["password:a"]);
        assert_eq!(got["password:b"], item(9, "me", Some(json!("changed"))));
        assert_eq!(got["password:new"], item(9, "me", Some(json!("5"))));
        assert_eq!(got["password:gone"], item(9, "me", None));
        for k in ["password:locked", "theme:x", "setting:hologram", "setting:scheme"] {
            assert_eq!(got[k], last[k], "{k}");
        }
    }

    #[test]
    fn joining_takes_the_shared_side_and_deletes_nothing() {
        let shared: Items = [
            ("password:both".into(), item(1, "b", Some(json!("theirs")))),
            ("password:deleted".into(), item(2, "b", None)),
            ("password:theirs".into(), item(1, "b", Some(json!("x")))),
        ]
        .into();
        let now = values(&[("password:both", json!("mine")), ("password:deleted", json!("still here")), ("password:mine", json!("y"))]);
        let got = join(&shared, &now, 9, "me");
        assert_eq!(got["password:both"], shared["password:both"]);
        assert_eq!(got["password:theirs"], shared["password:theirs"]);
        assert_eq!(got["password:deleted"], item(9, "me", Some(json!("still here"))));
        assert_eq!(got["password:mine"], item(9, "me", Some(json!("y"))));
    }

    #[test]
    fn settings_are_shared_one_by_one_and_this_computers_state_is_not() {
        let v = values_of(&payload(Vec::new(), Settings::default()), Path::new("/k"), Path::new("/h"));
        assert!(v.contains_key("setting:font_size") && v.contains_key("setting:scheme") && v.contains_key("ai:active") && v.contains_key("profile:claude"));
        for k in ["window", "sidebar_open", "sidebar_width", "statusbar_open", "ai_auto"] {
            assert!(!v.contains_key(&format!("setting:{k}")), "{k}");
            assert_eq!(normal(&format!("setting:{k}"), &json!(true)), None);
        }
        assert_eq!(normal("setting:font_size", &json!(900.0)), Some(json!(28.0)), "kept in range");
        assert_eq!(normal("setting:scheme", &json!("neon")), None);
        for (k, val) in &v {
            assert_eq!(normal(k, val).as_ref(), Some(val), "{k} reads back as it was written");
        }
    }

    #[test]
    fn a_server_using_an_imported_key_is_the_same_wherever_keys_are_kept() {
        let host = |p: &str| HostDef { alias: "web".into(), hostname: Some("h".into()), identity_file: Some(p.into()), ..HostDef::default() };
        let of = |p: &str, dir: &str| values_of(&payload(vec![host(p)], Settings::default()), Path::new(dir), Path::new("/home/a"))["host:web"].clone();
        assert_eq!(of("~/.config/coshell/keys/work", "/home/a/.config/coshell/keys"), of("/elsewhere/keys/work", "/elsewhere/keys"));
        assert!(of("~/.ssh/id", "/home/a/.config/coshell/keys").to_string().contains("~/.ssh/id"));
        assert_eq!(normal("host:other", &of("~/.ssh/id", "/k")), None, "filed under its own alias or not at all");
        assert_eq!(normal("key:../x", &json!({"private": "p"})), None);
    }
}
