# 암호화 백업·복구 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 설정 › 백업에서 모든 설정과 비밀 정보를 암호화 파일로 내보내고, 다른 컴퓨터에서 복구한다.

**Architecture:** `backup.rs`가 파일 형식(암호화)과 내용 모으기·적용을 맡고 UI를 모른다. `app/backup.rs`가 화면 상태와 메시지를, `ui_backup.rs`가 그리기를 맡는다. 키체인 접근과 Argon2는 `tokio::task::spawn_blocking`에서, 메모리의 서버 목록·설정·프로필 변경은 UI 스레드에서 한다.

**Tech Stack:** Rust 2024, iced 0.14, `argon2` 0.6 · `aes-gcm` 0.11 (이미 빌드에 있음), `unicode-normalization` 0.1 (신규), `zeroize`의 `serde` 기능.

**Spec:** `docs/superpowers/specs/2026-12-24-encrypted-backup-restore-design.md`

## Global Constraints

- 브랜치 `feat/backup-restore`에서 작업한다. 커밋에 Claude 표기(`Co-Authored-By` 등)를 넣지 않는다.
- 형식: `COSHELLBAK` · 버전 `1` · salt 16 · nonce 12 · 암호문. Argon2id 65536 KiB, t=3, p=1, 32바이트 키. AES-256-GCM, AAD는 암호문 앞 39바이트.
- 암호는 NFC 기준 8자 이상. 백업 파일 읽기 상한 16 MiB.
- 화면 문자열은 한국어 원문을 `tr`/`tf`로 감싸고 `i18n/en.rs`에 영어를 넣는다(기존 테스트가 누락을 잡는다).
- `Payload`의 `Debug`는 `Payload(..)`만 출력한다. 비밀 값은 `Zeroizing<String>`으로 든다.
- 테스트는 키체인 대신 `tests.rs`의 `MemSecrets`를, 파일은 `tempfile`을 쓴다.
- 전체 테스트: `cargo test --workspace --no-run`으로 한 번 빌드한 뒤, 네 크레이트를 한 명령에서 동시에 돌리고 각각의 종료 코드를 확인한다:
  `pids=(); for c in term ssh ai app; do cargo test -q -p coshell-$c & pids+=($!); done; r=0; for p in "${pids[@]}"; do wait "$p" || r=1; done; exit $r`

## Review Focus

1. 한글 암호가 자모 분리(NFD)로 들어온 경우: 같은 암호로 열려야 한다. → Task 1
2. 백업이 아닌 파일, 중간에 잘린 파일, 더 새로운 버전의 파일: 멈추거나 죽지 않고 각각 알맞은 오류를 보인다. → Task 1
3. 키 이름이 `../x`인 조작된 백업: 키 폴더 밖에 쓰지 않고 파일 전체를 거부한다. → Task 1
4. 파일을 여는 동안 설정 창을 닫았다가 다시 연 경우: 늦게 온 결과가 새 화면을 바꾸지 않는다. → Task 3
5. 열려 있는 탭의 서버가 백업에서는 운영인 경우: 복구 직후 그 탭에 운영 잠금이 걸린다. → Task 3

---

### Task 1: 암호화 파일 형식

**Files:**
- Create: `crates/coshell-app/src/backup.rs` (모듈 안 `mod tests`)
- Modify: `crates/coshell-app/Cargo.toml`, `crates/coshell-app/src/main.rs`(`mod backup;`), `crates/coshell-app/src/i18n/en.rs`

**Interfaces:**
- Consumes: `Settings`, `HostDef`, `ProfileStore`, `keys::check_name(&str) -> Result<(), String>`
- Produces:
  - `EXT: &str = "coshell-backup"`, `MIN_PASSWORD: usize = 8`
  - `Secret { id: String, value: Zeroizing<String> }`
  - `KeyItem { name: String, path: String, private: Zeroizing<String>, public: Option<String>, note: Option<String>, passphrase: Option<Zeroizing<String>> }`
  - `Payload { settings: Settings, hosts: Vec<HostDef>, ai: ProfileStore, passwords: Vec<Secret>, api_keys: Vec<Secret>, keys: Vec<KeyItem> }` (`Clone + PartialEq + Serialize + Deserialize`, 가린 `Debug`)
  - `check_password(&str) -> Result<(), String>`
  - `seal(&Payload, password: &str) -> Result<Vec<u8>, String>`
  - `open(&[u8], password: &str) -> Result<Payload, String>`
  - `write_file(&Path, &[u8]) -> Result<(), String>` (0600, 임시 파일 후 rename), `read_file(&Path) -> Result<Vec<u8>, String>`

- [ ] **Step 1: 실패하는 테스트를 쓴다.** `sample()`은 모든 필드를 채운 `Payload`이고 비밀번호 값은 `s3cret-pw`다.

```rust
#[test] fn round_trips_and_hides_everything() {
    let file = seal(&sample(), "correct horse").unwrap();
    assert_eq!(open(&file, "correct horse").unwrap(), sample());
    assert!(file.starts_with(b"COSHELLBAK\x01"));
    for s in ["s3cret-pw", "203.0.113.7"] { assert!(!file.windows(s.len()).any(|w| w == s.as_bytes())); }
    assert_ne!(file, seal(&sample(), "correct horse").unwrap());
    assert_eq!(format!("{:?}", sample()), "Payload(..)");
}
#[test] fn wrong_password_and_any_damage_are_refused() {
    let bad = "암호가 틀렸거나 파일이 손상되었습니다";
    let file = seal(&sample(), "correct horse").unwrap();
    assert_eq!(open(&file, "wrong horse").unwrap_err(), bad);
    for i in [11, 27, 39, file.len() - 1] { let mut f = file.clone(); f[i] ^= 1; assert_eq!(open(&f, "correct horse").unwrap_err(), bad); }
}
#[test] fn other_files_are_named_for_what_they_are() {
    let file = seal(&sample(), "correct horse").unwrap();
    for f in [&b""[..], b"hello", &file[..5]] { assert_eq!(open(f, "x").unwrap_err(), "CoShell 백업 파일이 아닙니다"); }
    assert_eq!(open(&file[..30], "x").unwrap_err(), "암호가 틀렸거나 파일이 손상되었습니다");
    let mut newer = file; newer[10] = 2;
    assert_eq!(open(&newer, "correct horse").unwrap_err(), "더 새로운 버전의 CoShell에서 만든 백업입니다. CoShell을 업데이트하세요");
}
#[test] fn hangul_password_opens_however_it_was_composed() {
    let file = seal(&sample(), "우리집비밀번호입니다").unwrap();
    let split: String = "우리집비밀번호입니다".nfd().collect();
    assert!(open(&file, &split).is_ok());
    assert!(check_password(&"가나다".nfd().collect::<String>()).is_err());
    assert!(check_password("1234567").is_err() && check_password("12345678").is_ok());
}
#[test] fn key_names_cannot_leave_the_key_folder() {
    let mut p = sample(); p.keys[0].name = "../x".into();
    assert!(open(&seal(&p, "correct horse").unwrap(), "correct horse").is_err());
}
#[test] fn files_are_private_and_bounded() {
    // write_file → 권한이 0600(unix), read_file로 같은 내용, 기존 파일 덮어쓰기 가능.
    // File::set_len(16 MiB + 1)로 만든 파일은 read_file이 "CoShell 백업 파일이 아닙니다"로 거부.
}
```

- [ ] **Step 2: 실패를 확인한다.** Run: `cargo test -p coshell-app backup::` · Expected: 컴파일 오류(`seal` 없음)
- [ ] **Step 3: 구현한다.** salt와 nonce는 `aes_gcm::aead::Generate`(OS 난수)로 매번 새로 만든다. `argon2`와 `aes-gcm`은 `zeroize` 기능을 켠다. 유도한 키와 JSON 평문은 `Zeroizing` 버퍼에 둔다. `open`은 헤더 검사 → 복호화 → JSON → 키 이름 검사 → `settings.sanitize()` 순서다.
- [ ] **Step 4: 통과를 확인한다.** Run: `cargo test -p coshell-app backup::` · Expected: 6 passed. 이어서 `cargo test -p coshell-app i18n` 통과.
- [ ] **Step 5: 커밋한다.** `feat(backup): encrypted backup file format`

---

### Task 2: 내용 모으기와 합치기

**Files:**
- Modify: `crates/coshell-app/src/backup.rs`, `settings.rs`, `hosts.rs`, `keys.rs`, `crates/coshell-ai/src/profile.rs`, `i18n/en.rs` (테스트는 각 파일의 `mod tests`, 비밀 저장소가 필요한 것은 `tests.rs`)

**Interfaces:**
- Consumes: Task 1의 타입, `conn::passphrase_key(&Path) -> String`, `keys::{SshKey, display_path, expand}`, `SecretStore`
- Produces:
  - `Settings::restored_from(&self, from: &Settings) -> Settings` (`window`, `sidebar_open`, `sidebar_width`, `statusbar_open`, `ai_auto`는 `self` 값)
  - `HostStore::merge(&mut self, hosts: Vec<HostDef>)`, `ProfileStore::merge(&mut self, other: ProfileStore)` (같은 별칭·ID는 제자리에서 바꾸고, 없던 것은 뒤에 붙인다. `other.active`가 결과에 있으면 그것을 쓴다)
  - `keys::replace(dir: &Path, name: &str, private: &str, public: Option<&str>, note: Option<&str>) -> Result<PathBuf, String>` (0600 임시 파일 후 rename, 백업에 없는 공개 키·메모 파일은 지운다)
  - `backup::Source { settings: Settings, hosts: Vec<HostDef>, ai: ProfileStore, accounts: Vec<String>, keys: Vec<SshKey>, home: PathBuf }`
  - `backup::collect(&Source, passwords: &dyn SecretStore, api: &dyn SecretStore) -> Result<Payload, String>`
  - `backup::restore_secrets(&mut Payload, keys_dir: &Path, home: &Path, passwords: &dyn SecretStore, api: &dyn SecretStore) -> Vec<String>` (실패한 항목의 설명, 모두 성공하면 빈 목록)
  - `backup::save_safety(dir: &Path, file: &[u8], now: u64) -> Result<PathBuf, String>`

- [ ] **Step 1: 실패하는 테스트를 쓴다.**
  - `restored_settings_keep_this_computers_state`: 위 다섯 필드는 그대로이고 `font_size`, `scheme`, `language`, `show_hidden`은 백업 값이다.
  - `merge_replaces_same_and_keeps_the_rest` (hosts와 profile에 하나씩): `[a, b]`에 `[b', c]`를 합치면 `[a, b', c]`. 프로필은 `active`도 확인하고, 없는 ID를 가리키는 `active`는 무시한다.
  - `collect_reads_saved_secrets_and_managed_keys_only`: 비밀번호가 없는 계정은 빠진다. `managed: false`인 키는 `keys`에 없고 서버의 `identity_file`은 그대로다. 환경 변수에서 온 API 키는 `api_keys`에 없다. 절대 경로로 적힌 가져온 키는 `KeyItem.path`와 같은 `~/…` 문자열로 바뀐다.
  - `collect_fails_when_a_key_cannot_be_read`: 오류에 키 이름이 들어 있다.
  - `restore_moves_keys_to_this_computers_folder`: 다른 home과 키 폴더로 복구하면 키 파일이 0600으로 생기고, 서버의 `identity_file`은 새 경로이고, 키 암호는 `passphrase_key(새 경로)`에 저장된다.
  - `restore_reports_failures_and_goes_on`: `web@h:22` 저장만 실패하는 저장소에서 목록은 1개이고 `web@h:22`를 포함하며 비밀 값은 포함하지 않는다. 나머지 비밀번호는 저장된다.
  - `safety_keeps_the_newest_five`: 6번 저장하면 `before-restore-*.coshell-backup`이 5개 남고 가장 오래된 것이 지워진다. 같은 폴더의 다른 파일은 남는다.
- [ ] **Step 2: 실패를 확인한다.** Run: `cargo test -p coshell-app -p coshell-ai` · Expected: 컴파일 오류
- [ ] **Step 3: 위 시그니처대로 구현한다.** `restore_secrets`는 키 → 키 암호 → 서버 비밀번호 → API 키 순서로 쓴다.
- [ ] **Step 4: 통과를 확인한다.** Run: 같은 명령 · Expected: 전부 통과
- [ ] **Step 5: 커밋한다.** `feat(backup): collect and merge servers, settings, profiles and secrets`

---

### Task 3: 설정 › 백업 화면과 안내 문서

**Files:**
- Create: `crates/coshell-app/src/app/backup.rs`, `crates/coshell-app/src/ui_backup.rs`
- Modify: `app.rs`(상태, 메시지, `SettingsTab::Backup`), `app/prefs.rs`(`close_settings`), `ai.rs`, `ui_settings.rs`(목록과 페이지), `main.rs`, `i18n/en.rs`, `README.md`, `README.ko.md`
- Test: `crates/coshell-app/src/tests.rs`

**Interfaces:**
- Consumes: Task 1, 2의 함수. 기존 `rebuild_config`, `persist_hosts`, `persist_settings`, `apply_settings`, `refresh_keys`, `password_key_of`, `keys_dir`
- Produces:
  - `CoShell.backup: BackupPage`, `CoShell.backup_seq: u64` (화면을 열거나 취소하거나 닫을 때마다 늘린다)
  - `enum BackupPage { Idle, Make { password, again, busy, error }, Open { file, password, busy, error }, Confirm { payload: Arc<Payload>, password, summary: Summary, busy, error } }` (암호는 `Zeroizing<String>`, `Default`는 `Idle`)
  - `Summary { hosts, keys, profiles, passwords, api_keys: usize, replaced: Vec<String> }` (`replaced`는 바뀌는 서버의 표시 이름)
  - `Message`: `BackupMake`, `BackupPassword(String)`, `BackupAgain(String)`, `BackupSave`, `BackupSaved(u64, Result<Option<Summary>, String>)`, `BackupPick`, `BackupPicked(u64, Option<PathBuf>)`, `BackupOpen`, `BackupOpened(u64, Result<Arc<Payload>, String>)`, `BackupApply`, `BackupApplied(u64, Result<(Arc<Payload>, Vec<String>), String>)`, `BackupCancel`
  - `Ai::secrets(&self) -> Arc<dyn SecretStore>`, `Ai::merge(&mut self, ProfileStore) -> Result<(), String>`

**동작 규칙**
- `BackupSave`: 암호 검사와 두 입력의 일치를 확인한 뒤 저장 위치를 고른다(기본 이름 `CoShell.coshell-backup`). 위치 선택을 취소하면 입력 화면에 그대로 머문다. 성공하면 `Idle`로 돌아가고 옮긴 개수를 알린다. 키체인 접근이 거부되면 값이 조용히 빠지므로 비밀번호와 API 키 개수를 꼭 보여 준다.
- `BackupApply`의 작업 스레드: `collect` → `seal` → `save_safety` → `restore_secrets`. 앞의 셋 중 하나라도 실패하면 `Err`로 끝나고 아무것도 바꾸지 않는다.
- 순번이 다른 `BackupPicked`, `BackupOpened`는 버린다. `BackupApplied(Ok)`는 순번과 상관없이 항상 적용한다(비밀 정보는 이미 쓰였다).
- 적용: 서버, 설정, 프로필을 합쳐 저장 → 설정 적용 → 키 목록 갱신 → 열린 탭의 `env` 갱신(`save_editor`와 같은 방식) → 설정 창 닫기. 오래된 초안이 복구한 값을 덮어쓰지 않게 하기 위해서다. 실패 목록이 있으면 알림에 보인다. 끝나면 `SettingsSave`처럼 `glass::apply()`를 돌려준다.
- `busy` 동안 버튼은 눌리지 않는다. 입력란의 Enter는 그 화면의 기본 버튼과 같다. 설정 창을 닫으면 `Idle`이 된다.

- [ ] **Step 1: 실패하는 테스트를 쓴다.** 파일 선택 창은 띄우지 않고 결과 메시지를 직접 넣는다.
  - `backup_page_checks_the_password_before_saving`: 7자는 거부, 두 입력이 다르면 `암호가 서로 다릅니다`, 화면에 입력한 암호가 보이지 않는다.
  - `restore_shows_what_changes_then_applies_it`: 서버 `web`이 양쪽에, `mine`이 이쪽에만 있다. 확인 화면에 `web`의 이름이 보인다. `BackupApplied` 뒤에 `web`은 백업 값, `mine`은 그대로이고, `hosts.toml`과 `settings.toml`을 다시 읽어도 같으며, `settings_draft`는 `None`이다.
  - `restore_marks_open_tabs_as_production`: 열린 `web` 탭의 `env`가 `None`에서 `Prod`로 바뀌고 탭은 닫히지 않는다.
  - `late_results_do_not_touch_a_new_page`: `BackupOpened(이전 순번, Ok)`를 받아도 `backup`은 `Idle`이다.
  - `failed_restore_changes_nothing`: `BackupApplied(순번, Err)` 뒤에 서버와 설정은 그대로이고 확인 화면에 오류가 보인다.
  - `a_failed_safety_backup_stops_the_restore`: 백업 폴더 자리에 일반 파일이 있으면 작업 함수가 `Err`이고 `MemSecrets`와 키 폴더가 그대로다.
- [ ] **Step 2: 실패를 확인한다.** Run: `cargo test -p coshell-app` · Expected: 컴파일 오류
- [ ] **Step 3: 구현한다.** 설정 창 목록의 `전체` 묶음 끝에 `백업`을 넣는다. 첫 화면에는 `백업 만들기`와 `백업 복구`, 그리고 "암호를 잊으면 백업을 열 수 없습니다"를 둔다.
- [ ] **Step 4: 통과를 확인한다.** Run: `cargo test -p coshell-app` · Expected: 전부 통과
- [ ] **Step 5: README 두 벌을 고친다.** 다른 컴퓨터로 옮기는 방법을 설정 부분에 넣는다. 자료 표에는 `~/.config/coshell/backups/` 행을 추가한다. 키체인에만 저장한다는 세 곳(영문 150, 165, 263행과 한국어 151, 166, 264행)에 "직접 만든 암호화 백업은 예외"를 밝힌다.
- [ ] **Step 6: 전체를 확인한다.** Global Constraints의 전체 테스트가 모두 통과하고 새 컴파일 경고가 없어야 한다. 그다음 임시 `XDG_CONFIG_HOME` 두 개로 앱을 실행해 백업 → 복구를 직접 해 본다. 키체인은 두 실행이 함께 쓰므로 비밀번호가 없는 시험용 서버만 쓴다.
- [ ] **Step 7: 커밋한다.** `feat(backup): back up and restore from Settings`
