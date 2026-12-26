# 암호화 자동 동기화 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 공유 폴더를 통해 서버, 설정, 비밀번호, 키를 암호화해 자동으로 맞춘다.

**Architecture:** `sync.rs`는 항목 지도, 합치기, 한 번 맞추기(`plan` → 적용 → `commit`)를 맡고 UI를 모른다. `app/sync.rs`는 5초마다 살피고 받은 변경을 앱에 적용한다. 파일 암호화와 내용 모으기는 `backup.rs`를 쓴다.

**Tech Stack:** 앞선 백업 작업과 같다. 새 의존성은 없다.

**Spec:** `docs/superpowers/specs/2026-12-24-encrypted-sync-design.md`

## Global Constraints

- 브랜치 `feat/backup-restore`. 커밋에 Claude 표기를 넣지 않는다. 화면 문자열은 `tr`/`tf`와 `en.rs`에 넣는다.
- 읽기 실패는 삭제가 아니다. `SecretStore::read`의 `Err`는 그 항목을 건드리지 않는다는 뜻이다.
- 키체인, 파일, Argon2는 `spawn_blocking`에서 다룬다.
- 전체 테스트는 한 번 빌드한 뒤 네 크레이트를 동시에 돌린다(백업 계획의 명령).

## Review Focus

1. 키체인이 잠긴 채 맞추는 경우: 다른 컴퓨터의 비밀번호가 지워지지 않는다. → Task 2
2. `hosts.toml`이 없어지거나 깨진 뒤 켠 경우: 서버가 모두 삭제로 전달되지 않고 되돌아온다. → Task 2, 3
3. 받은 변경을 적용하다 앱이 꺼진 경우: 다음 실행에서 옛 값이 새 변경으로 둔갑하지 않는다. → Task 2
4. 클라우드가 아직 덜 내려받은(잘린) 다른 컴퓨터의 파일: 그 파일만 건너뛰고 다음에 다시 읽는다. → Task 2
5. 서버 편집 창을 연 동안 도착한 변경: 닫을 때까지 적용하지 않는다. → Task 3

### Task 1: 연결 코드와 항목 지도

**Files:** Create `crates/coshell-app/src/sync.rs`; Modify `backup.rs`, `main.rs`, `crates/coshell-ai/src/profile.rs`

**Produces:**
- `SecretStore::read(&self, id) -> Result<Option<Zeroizing<String>>, String>` (기본 구현은 `Ok(self.get(id))`, `Keychain`은 없음과 실패를 구분)
- `new_code() -> Result<String, String>`, `parse_code(&str) -> Option<String>` (소문자, 공백, 줄표 없음, `O/I/L` 허용, 검사 글자 확인)
- `Item { at: u64, by: String, value: Option<Value> }`, `Items = BTreeMap<String, Item>`, `Values = BTreeMap<String, Value>`
- `values_of(&Payload, keys_dir, home) -> Values`, `normal(key, &Value) -> Option<Value>`
- `stamp(last: &Items, now: &Values, unread: &BTreeSet<String>, at: u64, me: &str) -> Items`, `join(shared: &Items, now: &Values, at, me) -> Items`, `merge(into: &mut Items, other: &Items)`

- [ ] 테스트: 코드 왕복과 한 글자 오타 거부 / 다른 설정 두 개를 각각 바꾸면 둘 다 남음 / 합치기는 순서와 상관없이 같은 결과 / 삭제 전달 / `unread` 항목은 삭제되지 않음 / 모르는 키와 모르는 설정은 그대로 / 가져온 키를 쓰는 서버의 값이 키 폴더와 상관없이 같음 / 처음 참여는 삭제 표시보다 이 컴퓨터의 항목이 우선
- [ ] 실패 확인 → 구현 → `cargo test -p coshell-app sync::` 통과 → 커밋 `feat(sync): link code and mergeable items`

### Task 2: 한 번 맞추기

**Files:** Modify `sync.rs`, `backup.rs`; Test `tests.rs`

**Produces:**
- `Config { folder: PathBuf, computer: String, rejoin: bool }` (`load/save`, `sync.toml`)
- `plan(&Config, code, dir: &Path, &Source, passwords, api) -> Result<Plan, String>`: 읽고 합치고, 비밀 정보와 키 파일을 적용한다. `Plan { items, before, changes: Vec<(String, Option<Value>)>, computers, skipped }`
- `commit(&Config, code, dir, &Items) -> Result<(), String>`: 마지막 지도와 내 파일을 쓴다
- `shared_exists(folder) -> bool`, `check_code(folder, code) -> Result<(), String>`, `fingerprint(folder, keys_dir)`, `leave(...)`

- [ ] 테스트: 두 컴퓨터의 추가·수정·삭제가 비밀번호와 키 파일까지 전달 / Review Focus 1~4 / 바꾸거나 지우기 전에 `before-sync-*` 백업, 추가만이면 만들지 않음 / 공유 폴더가 없으면 오류이고 만들지 않음 / 공유 폴더 파일에 비밀번호와 주소가 보이지 않음
- [ ] 실패 확인 → 구현 → 통과 → 커밋 `feat(sync): exchange changes through a shared folder`

### Task 3: 앱에 연결

**Files:** Create `app/sync.rs`; Modify `app.rs`, `app/backup.rs`, `app/prefs.rs`, `ui_backup.rs`, `ui_settings.rs`, `en.rs`, README 두 벌; Test `tests.rs`

- [ ] 테스트: 켜기(첫 컴퓨터는 코드 생성, 두 번째는 코드 입력, 틀린 코드는 거부) / 두 앱이 서로 맞춰짐 / 편집 중에는 기다림 / 읽지 못한 파일이 있으면 멈추고 다음에 다시 참여 / 열린 탭의 운영 표시 / 달라진 것이 없으면 아무 일도 하지 않음 / 끄기
- [ ] 실패 확인 → 구현 → 전체 테스트와 화면 확인 → README → 커밋 `feat(sync): keep computers in step from Settings`
