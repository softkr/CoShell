//! AI provider profiles (`~/.config/coshell/ai.toml`) and API-key storage.
//! Keys never touch the TOML file: they live in the OS keychain, with
//! `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` as a read-only fallback.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Keychain service name for API keys.
pub const KEYCHAIN_SERVICE: &str = "CoShell AI";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Anthropic => "Anthropic Messages",
            Format::OpenAi => "OpenAI Chat Completions",
        }
    }
    pub fn default_base(self) -> &'static str {
        match self {
            Format::Anthropic => "https://api.anthropic.com",
            Format::OpenAi => "https://api.openai.com",
        }
    }
    fn env_key(self) -> &'static str {
        match self {
            Format::Anthropic => "ANTHROPIC_API_KEY",
            Format::OpenAi => "OPENAI_API_KEY",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub format: Format,
    pub base_url: String,
    pub model: String,
    /// Proxies and compatible services: paths, auth, headers, parameters.
    #[serde(default, skip_serializing_if = "Advanced::is_default")]
    pub advanced: Advanced,
}

/// How the API key is sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthStyle {
    /// Anthropic: `x-api-key`; OpenAI: `Authorization: Bearer`.
    #[default]
    Auto,
    Bearer,
    /// A header named in `auth_header` (e.g. Azure's `api-key`).
    Header,
    /// Never sent.
    None,
}

impl AuthStyle {
    pub const ALL: [AuthStyle; 4] = [AuthStyle::Auto, AuthStyle::Bearer, AuthStyle::Header, AuthStyle::None];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// Optional per-profile overrides. Empty / `None` = the format's standard behaviour.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Advanced {
    /// Chat path after the base URL (`/v1/messages` …), or a full URL.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub chat_path: String,
    /// Model list path after the base URL (`/v1/models`), or a full URL.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub models_path: String,
    #[serde(skip_serializing_if = "is_auto")]
    pub auth: AuthStyle,
    /// Header for `AuthStyle::Header`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub auth_header: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<Header>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// `anthropic-version` header (Anthropic format).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub anthropic_version: String,
    /// JSON object merged into every chat request body (e.g. `{"top_p": 0.9}`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub extra_body: String,
}

fn is_auto(a: &AuthStyle) -> bool {
    *a == AuthStyle::Auto
}

fn token_ok(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

impl Advanced {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Problems that would make every request fail.
    pub fn check(&self) -> Result<(), String> {
        let en = crate::english();
        for h in &self.headers {
            let name = h.name.to_ascii_lowercase().replace(['-', '_'], "");
            if matches!(name.as_str(), "host" | "cookie" | "setcookie" | "auth" | "xauth")
                || ["authorization", "apikey", "token", "secret", "password", "credential", "subscriptionkey", "accesskey"]
                    .iter().any(|part| name.contains(part))
                // `X-Auth-Key`, `X-Functions-Key` …; an idempotency key is no secret.
                || (name.ends_with("key") && name != "idempotencykey")
                || h.name.eq_ignore_ascii_case(self.auth_header.trim())
            {
                return Err(if en {
                    format!("Remove the header {}: it is sensitive or reserved. Use the keychain and authentication settings for credentials.", h.name)
                } else {
                    format!("민감한 헤더 또는 예약 헤더 {}을(를) 삭제하세요. 인증 정보는 키체인과 인증 설정을 사용하세요.", h.name)
                });
            }
            if !token_ok(&h.name) || h.value.contains(['\r', '\n']) {
                return Err(if en { format!("Invalid header: {}", h.name) } else { format!("잘못된 헤더입니다: {}", h.name) });
            }
        }
        if self.auth == AuthStyle::Header && !token_ok(self.auth_header.trim()) {
            return Err(if en { "Enter the header name for the key".into() } else { "키를 보낼 헤더 이름을 입력하세요".into() });
        }
        if self.temperature.is_some_and(|t| !(0.0..=2.0).contains(&t)) {
            return Err(if en { "Temperature must be 0–2".into() } else { "temperature는 0–2 사이여야 합니다".into() });
        }
        if self.max_tokens == Some(0) {
            return Err(if en { "Max tokens must be above 0".into() } else { "최대 토큰은 1 이상이어야 합니다".into() });
        }
        if !self.extra_body.trim().is_empty() {
            match serde_json::from_str::<serde_json::Value>(&self.extra_body) {
                Ok(serde_json::Value::Object(_)) => {}
                _ => return Err(if en { "Extra JSON must be an object: {…}".into() } else { "추가 JSON은 {…} 형태의 객체여야 합니다".into() }),
            }
        }
        Ok(())
    }
}

impl Profile {
    /// Where its requests, and the key with them, go: `https://api.anthropic.com`. `None` if the
    /// address cannot be used.
    pub fn origin(&self) -> Option<String> {
        let url = reqwest::Url::parse(self.base_url.trim()).ok()?;
        url.origin().is_tuple().then(|| url.origin().ascii_serialization())
    }

    /// Local endpoints (Ollama …) usually need no key.
    pub fn is_local(&self) -> bool {
        let b = self.base_url.to_ascii_lowercase();
        b.contains("://localhost") || b.contains("://127.0.0.1") || b.contains("://[::1]")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileStore {
    pub active: String,
    pub profiles: Vec<Profile>,
}

impl Default for ProfileStore {
    fn default() -> Self {
        let p = |id: &str, name: &str, format, base: &str, model: &str| Profile {
            id: id.into(),
            name: name.into(),
            format,
            base_url: base.into(),
            model: model.into(),
            advanced: Advanced::default(),
        };
        Self {
            active: "claude".into(),
            profiles: vec![
                p("claude", "Claude", Format::Anthropic, "https://api.anthropic.com", "claude-sonnet-5-5"),
                p("openai", "OpenAI", Format::OpenAi, "https://api.openai.com", "gpt-5"),
                p("ollama", if crate::english() { "Ollama (local)" } else { "Ollama (로컬)" }, Format::OpenAi, "http://localhost:11434", "llama3.1"),
            ],
        }
    }
}

impl ProfileStore {
    /// `$XDG_CONFIG_HOME/coshell/ai.toml` or `~/.config/coshell/ai.toml`.
    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join(".config")))?;
        Some(base.join("coshell").join("ai.toml"))
    }

    /// Load, or defaults when the file does not exist.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let s: Self = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
                if s.profiles.is_empty() { Ok(Self::default()) } else { Ok(s) }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Save what the user has just edited, unless a profile of it cannot be used.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        for profile in &self.profiles {
            profile.advanced.check()?;
        }
        self.write(path)
    }

    /// Save as it is. A profile from an older version, or from another computer, may have what
    /// [`Advanced::check`] now refuses: it says so when it is used, and must not keep the
    /// others from being saved meanwhile.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("toml.tmp");
        // Custom headers may carry a credential: the file is the user's alone.
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        open.open(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()).and_then(|()| f.sync_all())).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// Take in `other`: a profile with an id already here replaces it, the rest are added.
    pub fn merge(&mut self, other: Self) {
        for p in other.profiles {
            match self.profiles.iter_mut().find(|x| x.id == p.id) {
                Some(x) => *x = p,
                None => self.profiles.push(p),
            }
        }
        if self.profiles.iter().any(|p| p.id == other.active) {
            self.active = other.active;
        }
    }

    pub fn active(&self) -> &Profile {
        self.profiles.iter().find(|p| p.id == self.active).unwrap_or(&self.profiles[0])
    }
}

/// Where API keys are kept.
pub trait SecretStore: Send + Sync {
    fn get(&self, id: &str) -> Option<Zeroizing<String>>;
    /// As [`get`](Self::get), but tells "there is none" from "it was not given out" (locked, refused).
    fn read(&self, id: &str) -> Result<Option<Zeroizing<String>>, String> {
        Ok(self.get(id))
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// OS keychain (macOS Keychain, Windows Credential Manager, Secret Service),
/// items filed under one service name.
pub struct Keychain(pub &'static str);

impl Keychain {
    /// AI API keys.
    pub const AI: Keychain = Keychain(KEYCHAIN_SERVICE);
}

impl SecretStore for Keychain {
    fn get(&self, id: &str) -> Option<Zeroizing<String>> {
        self.read(id).ok().flatten()
    }
    fn read(&self, id: &str) -> Result<Option<Zeroizing<String>>, String> {
        match keyring::Entry::new(self.0, id).and_then(|e| e.get_password()) {
            Ok(s) => Ok(Some(Zeroizing::new(s))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        keyring::Entry::new(self.0, id).and_then(|e| e.set_password(secret)).map_err(|e| e.to_string())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        match keyring::Entry::new(self.0, id).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    Keychain,
    Env,
    None,
}

/// Whether `base_url` is the provider's own endpoint, the only place its env key belongs.
fn is_providers_own(profile: &Profile) -> bool {
    let Ok(own) = reqwest::Url::parse(profile.format.default_base()) else { return false };
    [&profile.base_url, &crate::chat_url(profile), &crate::models_url(profile)].iter().all(|url| {
        reqwest::Url::parse(url.trim()).is_ok_and(|u| u.origin() == own.origin() && u.username().is_empty() && u.password().is_none())
    })
}

/// Key for `profile`: keychain first, then the provider's env var. The env var is the
/// provider's key, so it only goes to the provider: a proxy or a local server that merely
/// speaks the same format gets a key of its own or none.
pub fn resolve_key(profile: &Profile, store: &dyn SecretStore) -> (Option<Zeroizing<String>>, KeySource) {
    if let Some(k) = store.get(&profile.id) {
        return (Some(k), KeySource::Keychain);
    }
    match std::env::var(profile.format.env_key()) {
        Ok(k) if !k.is_empty() && is_providers_own(profile) => (Some(Zeroizing::new(k)), KeySource::Env),
        _ => (None, KeySource::None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("ai.toml");
        assert_eq!(ProfileStore::load(&path).unwrap(), ProfileStore::default());
        let s = ProfileStore { active: "ollama".into(), ..ProfileStore::default() };
        s.save(&path).unwrap();
        let back = ProfileStore::load(&path).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.active().format, Format::OpenAi);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("format = \"openai\"") && text.contains("format = \"anthropic\""));
        assert!(!text.to_lowercase().contains("key"), "no secrets in the file");
    }

    #[test]
    fn the_env_key_goes_only_to_the_providers_own_endpoint() {
        let s = ProfileStore::default();
        assert!(is_providers_own(&s.profiles[0]));
        assert!(!is_providers_own(&s.profiles[2]), "a local server is not the provider");
        let with = |base: &str| Profile { base_url: base.into(), ..s.profiles[0].clone() };
        assert!(is_providers_own(&with("https://api.anthropic.com/")));
        assert!(!is_providers_own(&with("https://api.anthropic.com.proxy.example/v1")));
        assert!(!is_providers_own(&with("https://proxy.example/anthropic")));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai.toml");
        ProfileStore::default().save(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn reject_sensitive_profile_headers_and_foreign_endpoints() {
        let mut store = ProfileStore::default();
        let p = &mut store.profiles[0];
        p.advanced.models_path = "https://other.example/models".into();
        assert!(!is_providers_own(p));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai.toml");
        for name in ["Authorization", "X-API-Key", "Cookie", "X-Auth-Token"] {
            store.profiles[0].advanced.headers = vec![Header { name: name.into(), value: "fixture".into() }];
            assert!(store.save(&path).is_err_and(|e| e.contains(name)), "says which");
            assert!(!path.exists());
        }
        for (name, ok) in [("X-Auth-Key", false), ("X-Functions-Key", false), ("Idempotency-Key", true), ("HTTP-Referer", true)] {
            let a = Advanced { headers: vec![Header { name: name.into(), value: "fixture".into() }], ..Advanced::default() };
            assert_eq!(a.check().is_ok(), ok, "{name}");
        }
        // One that is there already does not hold back the rest.
        store.write(&path).unwrap();
        assert_eq!(ProfileStore::load(&path).unwrap(), store);
    }

    #[test]
    fn a_profile_sends_to_one_origin() {
        let at = |base: &str| Profile { base_url: base.into(), ..ProfileStore::default().profiles[0].clone() }.origin();
        assert_eq!(at("https://api.anthropic.com").as_deref(), Some("https://api.anthropic.com"));
        assert_eq!(at(" https://API.anthropic.com:443/v1 "), at("https://api.anthropic.com"));
        assert_ne!(at("https://api.anthropic.com.evil.example"), at("https://api.anthropic.com"));
        assert_ne!(at("http://api.anthropic.com"), at("https://api.anthropic.com"));
        assert_eq!(at("not a url"), None);
    }

    #[test]
    fn local_detection() {
        let s = ProfileStore::default();
        assert!(s.profiles[2].is_local());
        assert!(!s.profiles[0].is_local());
    }

    #[test]
    fn merge_replaces_same_and_keeps_the_rest() {
        let p = |id: &str, model: &str| Profile { id: id.into(), model: model.into(), ..ProfileStore::default().profiles[0].clone() };
        let mut s = ProfileStore { active: "a".into(), profiles: vec![p("a", "1"), p("b", "2")] };
        s.merge(ProfileStore { active: "c".into(), profiles: vec![p("b", "9"), p("c", "3")] });
        assert_eq!(s, ProfileStore { active: "c".into(), profiles: vec![p("a", "1"), p("b", "9"), p("c", "3")] });
        // A backup that points nowhere does not change which one answers.
        s.merge(ProfileStore { active: "gone".into(), profiles: Vec::new() });
        assert_eq!((s.active.as_str(), s.profiles.len()), ("c", 3));
    }
}
