//! Encrypted backups: everything CoShell keeps, secrets included, in one file that only its
//! password opens. The way to take a setup to another computer.
//!
//! File: `COSHELLBAK` · version · salt · nonce · AES-256-GCM of the JSON [`Payload`], under a
//! key that Argon2id makes from the password. All that comes before the ciphertext is
//! authenticated with it. The cost is part of the version: changing it needs a new one.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aes_gcm::aead::{Aead, Generate, Payload as Sealed};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use coshell_ai::{ProfileStore, SecretStore};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::hosts::HostDef;
use crate::i18n::{tf, tr};
use crate::keys::{SshKey, display_path, expand};
use crate::settings::Settings;

/// Extension of backup files.
pub const EXT: &str = "coshell-backup";
/// Fewest letters in a password.
pub const MIN_PASSWORD: usize = 8;

/// Backups made before a restore, kept in case it was the wrong one.
const SAFETY_PREFIX: &str = "before-restore-";
const SAFETY_KEPT: usize = 5;

const MAGIC: &[u8; 10] = b"COSHELLBAK";
const VERSION: u8 = 1;
const SALT: usize = 16;
const NONCE: usize = 12;
const HEADER: usize = MAGIC.len() + 1 + SALT + NONCE;
/// Argon2id: memory in KiB, passes, lanes.
const COST: (u32, u32, u32) = (64 * 1024, 3, 1);
/// Far more than any setup takes; a bigger file is something else.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// Something from the keychain, under the account it is filed by.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Secret {
    pub id: String,
    pub value: Zeroizing<String>,
}

/// An SSH key imported into CoShell.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyItem {
    pub name: String,
    /// How servers refer to it on the computer the backup is from.
    pub path: String,
    pub private: Zeroizing<String>,
    pub public: Option<String>,
    pub note: Option<String>,
    pub passphrase: Option<Zeroizing<String>>,
}

/// What a backup holds.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    pub settings: Settings,
    pub hosts: Vec<HostDef>,
    pub ai: ProfileStore,
    pub passwords: Vec<Secret>,
    pub api_keys: Vec<Secret>,
    pub keys: Vec<KeyItem>,
}

/// It travels in messages, which are printed when debugging: never its contents.
impl std::fmt::Debug for Payload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Payload(..)")
    }
}

/// The password as it is used: Hangul is one sequence of letters whichever way the system
/// composed it.
fn normal(password: &str) -> Zeroizing<String> {
    Zeroizing::new(password.nfc().collect())
}

pub fn check_password(password: &str) -> Result<(), String> {
    if normal(password).chars().count() < MIN_PASSWORD {
        return Err(tf("암호는 {0}자 이상으로 정하세요", &[&MIN_PASSWORD]));
    }
    Ok(())
}

fn cipher(password: &str, salt: &[u8]) -> Result<Aes256Gcm, String> {
    let (memory, passes, lanes) = COST;
    let params = argon2::Params::new(memory, passes, lanes, Some(32)).map_err(|e| e.to_string())?;
    let mut key = Zeroizing::new([0u8; 32]);
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(normal(password).as_bytes(), salt, key.as_mut())
        .map_err(|e| e.to_string())?;
    Aes256Gcm::new_from_slice(key.as_ref()).map_err(|e| e.to_string())
}

/// The backup file for `payload`.
pub fn seal(payload: &Payload, password: &str) -> Result<Vec<u8>, String> {
    lock(MAGIC, &Zeroizing::new(serde_json::to_vec(payload).map_err(|e| e.to_string())?), password)
}

/// `text` as an encrypted file that begins with `magic`.
pub(crate) fn lock(magic: &[u8; 10], text: &[u8], password: &str) -> Result<Vec<u8>, String> {
    let salt = <[u8; SALT]>::try_generate().map_err(|e| e.to_string())?;
    let nonce = <[u8; NONCE]>::try_generate().map_err(|e| e.to_string())?;
    let mut file = Vec::with_capacity(HEADER);
    file.extend_from_slice(magic);
    file.push(VERSION);
    file.extend_from_slice(&salt);
    file.extend_from_slice(&nonce);
    let sealed = cipher(password, &salt)?.encrypt(&Nonce::from(nonce), Sealed { msg: text, aad: &file }).map_err(|e| e.to_string())?;
    file.extend_from_slice(&sealed);
    Ok(file)
}

/// What a backup file holds, checked in full: nothing of it is used unless all of it is good.
pub fn open(file: &[u8], password: &str) -> Result<Payload, String> {
    let mut payload: Payload = serde_json::from_slice(&unlock(MAGIC, file, password)?).map_err(|_| damaged())?;
    for k in &payload.keys {
        crate::keys::check_name(&k.name)?;
    }
    payload.settings = payload.settings.sanitize();
    Ok(payload)
}

fn damaged() -> String {
    tr("암호가 틀렸거나 파일이 손상되었습니다").into()
}

/// What [`lock`] was given.
pub(crate) fn unlock(magic: &[u8; 10], file: &[u8], password: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    match file.strip_prefix(magic).and_then(|rest| rest.first()) {
        Some(&VERSION) => {}
        Some(v) if *v > VERSION => return Err(tr("더 새로운 버전의 CoShell에서 만든 백업입니다. CoShell을 업데이트하세요").into()),
        _ => return Err(tr("CoShell 백업 파일이 아닙니다").into()),
    }
    let (header, sealed) = file.split_at_checked(HEADER).ok_or_else(damaged)?;
    let (salt, nonce) = header[MAGIC.len() + 1..].split_at(SALT);
    let nonce: [u8; NONCE] = nonce.try_into().map_err(|_| damaged())?;
    cipher(password, salt)?.decrypt(&Nonce::from(nonce), Sealed { msg: sealed, aad: header }).map(Zeroizing::new).map_err(|_| damaged())
}

/// Write a backup only its owner can read; a file already there is replaced whole or not at all.
pub fn write_file(path: &Path, file: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = Path::new(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(tmp).map_err(|e| e.to_string())?;
    let written = out.write_all(file).and_then(|()| out.sync_all());
    drop(out);
    written.and_then(|()| std::fs::rename(tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(tmp);
        e.to_string()
    })
}

pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let mut file = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut file)).map_err(|e| e.to_string())?;
    if file.len() as u64 > MAX_FILE {
        return Err(tr("CoShell 백업 파일이 아닙니다").into());
    }
    Ok(file)
}

/// What a backup is made from: the state at one moment, so the keychain can be read elsewhere.
#[derive(Clone)]
pub struct Source {
    pub settings: Settings,
    pub hosts: Vec<HostDef>,
    pub ai: ProfileStore,
    /// Keychain accounts of the servers, whether or not a password is saved.
    pub accounts: Vec<String>,
    /// Keychain accounts of the AI profiles' keys.
    pub api_ids: Vec<String>,
    pub keys: Vec<SshKey>,
    pub home: PathBuf,
}

/// Read the saved secrets and imported keys. Slow (the keychain may ask the user): not for
/// the UI thread. Also returns the accounts of what the keychain would not give out.
pub fn collect(source: &Source, passwords: &dyn SecretStore, api: &dyn SecretStore) -> Result<(Payload, Vec<String>), String> {
    let mut unread = Vec::new();
    let mut read = |store: &dyn SecretStore, id: &str| {
        store.read(id).unwrap_or_else(|_| {
            unread.push(id.to_string());
            None
        })
    };
    let mut hosts = source.hosts.clone();
    // Paths under home in the one form that means the same on every computer.
    for p in hosts.iter_mut().filter_map(|h| h.identity_file.as_mut()) {
        *p = display_path(&expand(p, &source.home), &source.home);
    }
    let mut keys = Vec::new();
    for k in source.keys.iter().filter(|k| k.managed) {
        let path = display_path(&k.path, &source.home);
        let private = std::fs::read_to_string(&k.path).map_err(|e| tf("SSH 키 {0}을(를) 읽지 못했습니다: {1}", &[&k.name, &e]))?;
        keys.push(KeyItem {
            name: k.name.clone(),
            path,
            private: Zeroizing::new(private),
            public: crate::keys::public_beside(&k.path).or_else(|| k.info.public.clone()),
            note: k.note.clone(),
            passphrase: read(passwords, &crate::conn::passphrase_key(&k.path)),
        });
    }
    let mut saved = |store: &dyn SecretStore, ids: &[String]| ids.iter().filter_map(|id| Some(Secret { id: id.clone(), value: read(store, id)? })).collect();
    let (passwords, api_keys) = (saved(passwords, &source.accounts), saved(api, &source.api_ids));
    Ok((Payload { settings: source.settings.clone(), hosts, ai: source.ai.clone(), passwords, api_keys, keys }, unread))
}

/// Put a backup's keys and secrets on this computer, and point its servers at where the keys
/// are now. `keep` are accounts to leave alone: what they hold now is not in the safety backup.
/// What was not stored is returned, named without its contents; the rest is done.
pub fn restore_secrets(payload: &mut Payload, keep: &[String], keys_dir: &Path, home: &Path, passwords: &dyn SecretStore, api: &dyn SecretStore) -> Vec<String> {
    let mut failed = Vec::new();
    let mut store = |to: &dyn SecretStore, id: &str, value: &str| {
        let done = if keep.iter().any(|k| k == id) { Err(tr("지금 값을 읽지 못해 바꾸지 않았습니다").into()) } else { to.set(id, value) };
        if let Err(e) = done {
            failed.push(tf("키체인 {0}: {1}", &[&id, &e]));
        }
    };
    let mut unwritten = Vec::new();
    for k in &payload.keys {
        let account = crate::conn::passphrase_key(&keys_dir.join(&k.name));
        if keep.contains(&account) {
            unwritten.push(tf("SSH 키 {0}: {1}", &[&k.name, &tr("지금 값을 읽지 못해 바꾸지 않았습니다")]));
            continue;
        }
        let same = std::fs::read_to_string(keys_dir.join(&k.name)).is_ok_and(|old| old.trim() == k.private.trim());
        let path = match crate::keys::replace(keys_dir, &k.name, &k.private, k.public.as_deref(), k.note.as_deref()) {
            Ok(p) => p,
            Err(e) => {
                unwritten.push(tf("SSH 키 {0}: {1}", &[&k.name, &e]));
                continue;
            }
        };
        let here = display_path(&path, home);
        for used in payload.hosts.iter_mut().filter_map(|h| h.identity_file.as_mut()).filter(|p| **p == k.path) {
            used.clone_from(&here);
        }
        match &k.passphrase {
            Some(p) => store(passwords, &account, p),
            // The one saved was for the key that was here: it would be tried in vain, without asking.
            None if !same => {
                let _ = passwords.delete(&account);
            }
            None => {}
        }
    }
    for s in &payload.passwords {
        store(passwords, &s.id, &s.value);
    }
    for s in &payload.api_keys {
        store(api, &s.id, &s.value);
    }
    unwritten.append(&mut failed);
    unwritten
}

/// Everything a restore does away from the screen: back up `source`, what is here now, with the
/// same password, then put the backup's keys and secrets in place. An error means nothing has
/// changed. Returns the backup with this computer's key paths, and what could not be stored.
pub fn restore(source: &Source, from: &Payload, password: &str, config_dir: &Path, now: u64, passwords: &dyn SecretStore, api: &dyn SecretStore) -> Result<(Arc<Payload>, Vec<String>), String> {
    let mut source = source.clone();
    // Also what is saved here under accounts that are on no list, where the backup has its own.
    for (ids, theirs) in [(&mut source.accounts, &from.passwords), (&mut source.api_ids, &from.api_keys)] {
        for s in theirs {
            if !ids.contains(&s.id) {
                ids.push(s.id.clone());
            }
        }
    }
    // And under the profiles it brings: see below.
    for p in &from.ai.profiles {
        if !source.api_ids.contains(&p.id) {
            source.api_ids.push(p.id.clone());
        }
    }
    let keys_dir = config_dir.join("keys");
    let (here, mut keep) = collect(&source, passwords, api)?;
    // A file in the way that is no key we know: it is not in the safety backup either.
    let known = |name: &str| source.keys.iter().any(|k| k.managed && k.name.to_lowercase() == name.to_lowercase());
    keep.extend(from.keys.iter().map(|k| (known(&k.name), keys_dir.join(&k.name))).filter(|(known, p)| !known && p.exists()).map(|(_, p)| crate::conn::passphrase_key(&p)));
    let here = seal(&here, password)?;
    save_safety(&config_dir.join("backups"), &here, now).map_err(|e| tf("지금 상태를 백업하지 못해 복구를 멈췄습니다: {0}", &[&e]))?;
    let mut payload = from.clone();
    let mut failed = drop_moved_keys(&source.ai, &mut payload, &keep, api);
    failed.extend(restore_secrets(&mut payload, &keep, &keys_dir, &source.home, passwords, api));
    Ok((Arc::new(payload), failed))
}

/// The profiles of `p` that send somewhere else than the one with the same id in `here`.
pub fn moved_profiles<'a>(here: &'a ProfileStore, p: &'a Payload) -> impl Iterator<Item = &'a coshell_ai::Profile> {
    p.ai.profiles.iter().filter(|p| {
        let now = here.profiles.iter().find(|x| x.id == p.id).and_then(|x| x.origin());
        now.is_none() || now != p.origin()
    })
}

/// A key was given for the address its profile has here, and is filed under the profile's id
/// alone: under a profile that now sends elsewhere it would go there. It is in the safety
/// backup; the backup may bring one for the new address. A profile whose key would not go
/// stays as it is.
fn drop_moved_keys(here: &ProfileStore, payload: &mut Payload, keep: &[String], api: &dyn SecretStore) -> Vec<String> {
    let stuck: Vec<_> = moved_profiles(here, payload).filter(|p| keep.contains(&p.id) || api.delete(&p.id).is_err()).map(|p| (p.id.clone(), p.name.clone())).collect();
    payload.ai.profiles.retain(|p| !stuck.iter().any(|(id, _)| *id == p.id));
    payload.api_keys.retain(|k| !stuck.iter().any(|(id, _)| *id == k.id));
    stuck.iter().map(|(_, name)| tf("AI 프로필 {0}: 저장된 API 키를 지우지 못해 주소를 바꾸지 않았습니다", &[name])).collect()
}

/// Keep `file`, a backup of the state a restore is about to change; `now` in Unix seconds.
/// Only the newest few stay.
pub fn save_safety(dir: &Path, file: &[u8], now: u64) -> Result<PathBuf, String> {
    save_kept(dir, SAFETY_PREFIX, SAFETY_KEPT, file, now)
}

/// Keep `file` under `prefix` and the time, with the newest `keep` of its kind.
pub(crate) fn save_kept(dir: &Path, prefix: &str, keep: usize, file: &[u8], now: u64) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Never over one made in the same second.
    let path = (now..).map(|n| dir.join(format!("{prefix}{n}.{EXT}"))).find(|p| !p.exists()).unwrap_or_default();
    write_file(&path, file)?;
    let made = |p: &Path| p.file_name()?.to_str()?.strip_prefix(prefix)?.strip_suffix(EXT)?.strip_suffix('.')?.parse::<u64>().ok();
    let mut old: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| Some((made(&e.path())?, e.path()))).collect();
    old.sort();
    for (_, p) in old.iter().rev().skip(keep) {
        let _ = std::fs::remove_file(p);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::Env;

    const BAD: &str = "암호가 틀렸거나 파일이 손상되었습니다";
    const NOT_OURS: &str = "CoShell 백업 파일이 아닙니다";

    fn sample() -> Payload {
        let secret = |id: &str, value: &str| Secret { id: id.into(), value: Zeroizing::new(value.into()) };
        Payload {
            settings: Settings { font_size: 15.0, ..Settings::default() },
            hosts: vec![HostDef {
                alias: "web".into(),
                env: Env::Prod,
                name: Some("웹 서버".into()),
                hostname: Some("203.0.113.7".into()),
                forwards: vec!["L:15432:127.0.0.1:5432".into()],
                ..HostDef::default()
            }],
            ai: ProfileStore::default(),
            passwords: vec![secret("deploy@203.0.113.7:22", "s3cret-pw")],
            api_keys: vec![secret("claude", "sk-ant-1")],
            keys: vec![KeyItem {
                name: "회사 키".into(),
                path: "~/.config/coshell/keys/회사 키".into(),
                private: Zeroizing::new("-----BEGIN".into()),
                public: Some("ssh-ed25519 AAAA".into()),
                note: Some("배포용".into()),
                passphrase: Some(Zeroizing::new("key-pass".into())),
            }],
        }
    }

    #[test]
    fn round_trips_and_hides_everything() {
        let file = seal(&sample(), "correct horse").unwrap();
        assert_eq!(open(&file, "correct horse").unwrap(), sample());
        assert!(file.starts_with(b"COSHELLBAK\x01"));
        for s in ["s3cret-pw", "203.0.113.7"] {
            assert!(!file.windows(s.len()).any(|w| w == s.as_bytes()), "{s} is readable");
        }
        assert_ne!(file, seal(&sample(), "correct horse").unwrap(), "fresh salt and nonce every time");
        assert_eq!(format!("{:?}", sample()), "Payload(..)");
    }

    #[test]
    fn wrong_password_and_any_damage_are_refused() {
        let file = seal(&sample(), "correct horse").unwrap();
        assert_eq!(open(&file, "wrong horse").unwrap_err(), BAD);
        // Salt, nonce, contents, tag.
        for i in [11, 27, 39, file.len() - 1] {
            let mut f = file.clone();
            f[i] ^= 1;
            assert_eq!(open(&f, "correct horse").unwrap_err(), BAD, "byte {i}");
        }
    }

    #[test]
    fn other_files_are_named_for_what_they_are() {
        let file = seal(&sample(), "correct horse").unwrap();
        for f in [&b""[..], b"hello", &file[..5]] {
            assert_eq!(open(f, "x").unwrap_err(), NOT_OURS);
        }
        assert_eq!(open(&file[..30], "x").unwrap_err(), BAD);
        let mut newer = file;
        newer[10] = 2;
        assert_eq!(open(&newer, "correct horse").unwrap_err(), "더 새로운 버전의 CoShell에서 만든 백업입니다. CoShell을 업데이트하세요");
    }

    #[test]
    fn hangul_password_opens_however_it_was_composed() {
        let file = seal(&sample(), "우리집비밀번호입니다").unwrap();
        let split: String = "우리집비밀번호입니다".nfd().collect();
        assert!(open(&file, &split).is_ok());
        assert!(check_password(&"가나다".nfd().collect::<String>()).is_err(), "three letters however many pieces");
        assert!(check_password("1234567").is_err());
        assert!(check_password("12345678").is_ok());
    }

    #[test]
    fn key_names_cannot_leave_the_key_folder() {
        let mut p = sample();
        p.keys[0].name = "../x".into();
        assert!(open(&seal(&p, "correct horse").unwrap(), "correct horse").is_err());
    }

    #[test]
    fn files_are_private_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.coshell-backup");
        std::fs::write(&path, "older").unwrap();
        write_file(&path, b"contents").unwrap();
        assert_eq!(read_file(&path).unwrap(), b"contents");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing left behind");

        std::fs::File::create(&path).unwrap().set_len(16 * 1024 * 1024 + 1).unwrap();
        assert_eq!(read_file(&path).unwrap_err(), NOT_OURS);
    }

    #[test]
    fn safety_keeps_the_newest_five() {
        let dir = tempfile::tempdir().unwrap();
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        std::fs::write(backups.join("mine.coshell-backup"), "kept").unwrap();
        // 9 → 10 digits: newest by time, not by spelling.
        for now in 999_999_997..1_000_000_003 {
            assert!(save_safety(&backups, b"x", now).unwrap().exists());
        }
        let mut names: Vec<_> = std::fs::read_dir(&backups).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        let mut want: Vec<_> = (999_999_998..1_000_000_003).map(|n| format!("before-restore-{n}.coshell-backup")).collect();
        want.push("mine.coshell-backup".into());
        want.sort();
        assert_eq!(names, want);
    }
}
