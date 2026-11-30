# 대화·터미널 한 흐름 + 완전 허용 모드 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 대화 시트를 없애고 대화를 터미널 블록 흐름 안에 그리며, AI가 변경·위험 명령까지 스스로 실행하는 탭 단위 완전 허용 모드를 추가한다.

**Architecture:** 명령마다 일련번호(`Meta::seq`)를 주고 대화 조각마다 닻(생길 때의 다음 일련번호)을 기록한다. 순수 함수 `stream::order`가 블록과 조각의 그릴 순서를 정하고, `ui_term::view`가 그 순서대로 `block_card`와 `ui_ai`의 조각을 한 칼럼에 쌓는다. 자동 실행 범위는 전역 `settings.ai_agent`(저장)와 탭의 `full_allow`(저장 안 함)로 정한다.

**Tech Stack:** Rust, iced (vendored `iced_wgpu`/`winit`), `iced_test` 시뮬레이터, `alacritty_terminal`.

**Spec:** `docs/superpowers/specs/2026-11-30-unified-stream-full-allow-design.md`

## Global Constraints

- 바꾸는 곳은 `crates/coshell-app`뿐이다.
- 색은 `theme.rs`에 있는 것만 쓴다. 독의 빛나는 테두리(`glow`)는 그대로 둔다.
- UI 문자열은 한국어 원문을 `tr`/`tf`로 감싸고 `i18n/en.rs`에 영어를 넣는다.
- 설정 파일 형식에 새 키를 넣지 않는다. `chat_part`는 없애되 옛 파일은 계속 읽혀야 한다(`#[serde(default)]`, 모르는 키 무시).
- 완전 허용은 저장하지 않고, 운영(Prod) 탭에서는 켤 수 없다.
- 한도: 조회만 4회·20초, 완전 허용 20회·120초.
- 검증 명령: `cargo test -p coshell-app` (작업 디렉터리 `/Volumes/work/CoShell`).
- 커밋은 사용자가 요청할 때만 한다. 각 작업의 끝은 "테스트 통과"다.

## Review Focus

1. 같은 명령을 두 번 실행(`ls` → 질문 → `ls`): 대화는 두 블록 사이에 있어야 한다. → Task 1 테스트.
2. 지우기(`TermClear`)가 `metas`를 비운다: 그 전의 대화는 화면에서 내려가고, 그 뒤의 질문은 보여야 한다. → Task 1, Task 2 테스트.
3. AI 명령의 블록이 아직 화면에 없음(에코 전) 또는 밀려 나감: 질문과 말이 깜빡이며 사라지지 않고, 결과는 `exec_panel`로 보인다. → Task 1, Task 2 테스트.
4. 완전 허용 탭 A가 있는데 탭 B에서 `끔` → `조회만`: A의 완전 허용이 되살아나지 않는다. → Task 5 테스트.
5. AI 명령 실행 중 사용자가 Esc로 질문 모드를 닫음: 중지 버튼과 완전 허용 표시가 계속 보인다. → Task 4 테스트.

---

### Task 1: 일련번호, 닻, 순서 함수

**Files:**
- Create: `crates/coshell-app/src/stream.rs`
- Modify: `main.rs`(mod 선언), `blocks.rs`(`Meta`), `app.rs`(`Tab`, `Meta::new` 호출부, `TermClear`), `ai.rs`(`Turn`, `Exec`, `begin`, `stream`), `tests.rs`(`turn` 헬퍼)

**Interfaces — Produces:**
- `blocks::Meta { seq: u64, .. }`; `Meta::new(cmd: &str, source: Source, seq: u64)`.
- `Tab { next_seq: u64, cleared_seq: u64, .. }`; `Tab::push_meta(&mut self, cmd: &str, source: Source) -> u64` (번호를 주고 `next_seq`를 올린다). `Meta::new`를 부르는 모든 곳이 이것을 쓴다.
- `ai::Turn { anchor: u64, .. }`: 턴이 만들어질 때의 `tab.next_seq`. `Ai::begin`/`stream`/`send`/`retry`에 `anchor: u64` 인자를 더한다. 숨김 결과 턴도 같다.
- `ai::Exec { seq: Option<u64>, .. }`: 그 실행의 `Meta::seq`(입력하지 못했으면 `None`).
- `TermClear`: `metas.clear()` 뒤 `cleared_seq = next_seq`.
- `stream.rs`:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item { Block(usize), Piece(usize) }

/// `block_seqs[i]`: 보이는 블록 i에 맞은 Meta의 seq. `anchors[j]`: 조각 j의 닻(대화 순서대로).
/// floor = max(cleared, 맞은 블록 중 가장 작은 seq(없으면 0)).
/// 닻 < floor 인 조각은 빠진다. 조각 j는 seq >= anchors[j] 인 첫 블록 앞, 없으면 맨 뒤.
/// 맞지 않은 블록은 제자리. 같은 자리의 조각은 주어진 순서대로.
pub fn order(block_seqs: &[Option<u64>], anchors: &[u64], cleared: u64) -> Vec<Item>
```

- [ ] **Step 1: 실패하는 테스트** (`stream.rs`의 `#[cfg(test)] mod tests`)

```rust
use Item::{Block as B, Piece as P};
#[test] fn pieces_sit_before_the_first_later_block() {
    // ls(0) → 질문(닻 1) → ls(1)
    assert_eq!(order(&[Some(0), Some(1)], &[1], 0), [B(0), P(0), B(1)]);
}
#[test] fn pieces_after_the_last_block_go_last_in_order() {
    assert_eq!(order(&[Some(0)], &[1, 1], 0), [B(0), P(0), P(1)]);
}
#[test] fn scrolled_out_talk_is_dropped_but_the_floor_block_keeps_its_own() {
    // 보이는 가장 오래된 블록이 seq 5: 닻 3은 빠지고 닻 5(그 블록 앞의 질문)는 남는다.
    assert_eq!(order(&[Some(5), Some(6)], &[3, 5, 6], 0), [P(1), B(0), P(2), B(1)]);
}
#[test] fn unmatched_blocks_stay_put_and_do_not_set_the_floor() {
    assert_eq!(order(&[None, Some(2)], &[1, 3], 0), [B(0), P(0), B(1), P(1)]);
}
#[test] fn with_no_blocks_everything_since_the_clear_shows() {
    assert_eq!(order(&[], &[2, 4, 5], 4), [P(1), P(2)]);
    assert_eq!(order(&[], &[0, 1], 0), [P(0), P(1)]);
}
```

- [ ] **Step 2:** `cargo test -p coshell-app stream::` → 컴파일 실패(`order` 없음).
- [ ] **Step 3:** `order` 구현, `Meta::seq`/`Tab::push_meta`/`Turn::anchor`/`Exec::seq`/`cleared_seq` 배선. `run_in_terminal`은 `push_meta`의 반환값을 `Exec::seq`에 넣는다.
- [ ] **Step 4:** `tests.rs`에 추가하고 전체 통과 확인:

```rust
#[test] fn clearing_the_terminal_moves_the_floor_and_numbers_keep_counting() {
    // quiet_tab → push_meta 두 번 → TermClear → next_seq == 2, cleared_seq == 2, metas 비어 있음
}
```

Run: `cargo test -p coshell-app` → PASS.

---

### Task 2: 흐름 그리기 (시트와 나란히 있는 동안)

**Files:**
- Modify: `ui_ai.rs`, `ui_term.rs`, `tests.rs`

**Interfaces — Consumes:** Task 1 전부.

**Interfaces — Produces:**
- `ui_ai::pieces<'a>(tab: &'a Tab, guard: bool, fold: f32, visible: &dyn Fn(u64) -> bool) -> Vec<(u64, El<'a>)>`: 숨김이 아닌 턴을 조각으로 나눈다. `visible(seq)`는 그 실행의 블록이 화면에 있는지.
  - 질문 턴: `(turn.anchor, user_turn)`.
  - 답변 턴: `a = turn.anchor`에서 시작해 `assist::segments`를 따라간다. 글은 모아서 `(a, prose)`. 셸 코드가 `execs`의 실행과 맞으면(지금처럼 `cmd`로, 최신 것) 그 `seq = s`에 대해: 글을 `(s, prose)`로 내보내고, `visible(s)`가 아니면 `(s, exec_panel)`을 내보내고, `a = s + 1`. `seq`가 `None`이면 `(a, exec_panel)`. 맞는 실행이 없으면 `(a, command_card)`.
  - 턴 끝: `stopped`면 `(a, "응답을 중지했습니다")`, 일하는 중인 최신 답변이면 `(a, working_label)`.
  - 운영 탭 확인 줄(`exec_panel` 안에 있던 것)은 블록이 보일 때도 필요하므로 따로 `(s + 1, 확인 줄)`로 내보낸다.
  - 끝에 `chat.error`가 있으면 `(tab.next_seq, error_card)`.
  - 세로 선과 점(`Line`, `Node`)은 쓰지 않는다. AI의 말 앞에는 작은 점 하나(`theme::SLATE_300`)만 둔다.
- `ui_term::view`: `match_metas`로 `block_seqs`를 만들고, 검색어가 없으면 `pieces`를 구해 `stream::order`대로 쌓는다. 검색어가 있으면 조각 없이 지금처럼.
- `block_card`: `Source::Ai`면 명령 줄과 출력 앞에 `IN`/`OUT` 라벨(폭 40, `exec_panel`의 `label`과 같은 모양). 출력 색은 그대로.
- 질문 모드가 이 탭에 열려 있고 `chat.turns`가 비어 있고 오류가 없으면 흐름 맨 아래에 `welcome(tab)`(최대 폭 420, 가운데).

- [ ] **Step 1: 실패하는 테스트** (`tests.rs`)

```rust
#[test] fn talk_shows_in_the_block_stream_between_commands() {
    // quiet_tab; feed: "me@host:~ $ ls\r\na\r\nme@host:~ $ "; push_meta("ls", User)
    // 질문(닻 1) + 답변 "두 개 있어요." 를 넣는다. app.ask 는 None.
    // ui.find("두 개 있어요.") 성공: 질문 모드가 닫혀 있어도 대화가 흐름에 보인다.
}
#[test] fn an_ai_command_shows_once_as_a_block_with_in_and_out() {
    // reply(.., "```bash\nls -al\n```") → feed 에코와 출력, 프롬프트 → AgentDone
    // ui.find("IN"), ui.find("OUT") 성공; "실행 완료"(exec_panel)는 없음.
}
#[test] fn a_command_whose_block_is_gone_falls_back_to_its_saved_output() {
    // 위와 같이 실행한 뒤 화면을 지운다(feed "\x1b[2J\x1b[3J\x1b[H" + 프롬프트; cleared_seq 는 그대로)
    // ui.find("실행 완료") 성공.
}
#[test] fn search_hides_the_talk() { /* app.search 에 검색어 → 답변 글을 찾지 못함 */ }
```

- [ ] **Step 2:** 실행 → FAIL.
- [ ] **Step 3:** 구현.
- [ ] **Step 4:** `cargo test -p coshell-app` → 새 테스트 PASS. 시트 테스트는 아직 통과해야 한다(시트가 같은 대화를 한 번 더 그리므로 `find`가 여러 개를 찾아 실패하는 테스트는 Task 3에서 고치고, 여기서는 그 목록을 적어 둔다).

---

### Task 3: 시트 제거, 독 정리

**Files:**
- Modify: `ui_term.rs`, `ui_ai.rs`, `ui.rs`, `app.rs`, `settings.rs`, `main.rs`, `tests.rs`
- Delete: `genie.rs`, `glass.rs`, `glass.wgsl` (다른 사용처가 없을 때만. `grep`으로 확인)

**Interfaces — Produces:**
- 없앰: `chat_sheet`, `chat_overlay`, `scrim`, `sheet_motion`, `sheet_target`, `chat_room`, `chat_span`, `chat_width`, `sheet_conversation`, `turns`, `Line`, `Node`, `exec_node`; `CoShell`의 `aside`, `sheet_dims`, `chat_closed`/`chat_outro`, `chat_aside`, `sheet_size`, `aside_moving`, 폭 드래그 처리와 메시지; `Settings::chat_part`와 `CHAT_PART_*`.
- `ask_row`: 입력 왼쪽에 구슬(`ui::face`, 높이 `DOCK_FACE`). 답변이 오는 동안 지금 시트 구슬과 같은 표정/움직임.
- `ui_term::view`의 독: 질문 모드면 `column![ask_row, tools_row]`. `ui_ai::sheet_tools`를 `dock_tools`로 이름을 바꾸고 독 폭에 맞춘다.
- `ui_term::talk_only<'a>(app, tab) -> Option<El<'a>>`: 블록 뷰가 없고 이 탭에 질문 모드가 열려 있을 때, 불투명한 배경(`theme::BG_0`) 위에 `pieces`(visible은 항상 false, `cleared`는 0) + 독. `ui.rs::body`의 `chat_overlay` 자리에서 쓴다.

- [ ] **Step 1: 테스트를 새 화면에 맞게 고치고 추가**

```rust
#[test] fn chat_opens_and_closes_with_its_shortcut_and_tabs_stay_compact() {
    // 닫힘: "컨텍스트 연동"(Task 5 뒤에는 모드 선택) 과 환영 글이 없음.
    // ⌘L: 환영 글과 도구 줄이 보임. 다시 ⌘L: 사라짐.
}
#[test] fn without_block_view_the_talk_covers_the_terminal_only_while_asking() {
    // app.settings.block_view = false; 대화를 넣는다.
    // ask 없음 → 답변 글을 찾지 못함. ask 있음 → 찾음.
}
#[test] fn old_settings_with_chat_part_still_load() {
    // toml/json 문자열에 chat_part = 0.5 → Settings 로 읽힘
}
```

`chat_part`·시트 폭·비켜나기·지니를 검사하던 테스트는 지운다. 스냅샷 이름(`ai-panel`, `ai-closed`)은 그대로 둔다.

- [ ] **Step 2:** 실행 → FAIL.
- [ ] **Step 3:** 제거와 구현. 경고(`dead_code`) 없이 빌드되어야 한다.
- [ ] **Step 4:** `cargo test -p coshell-app` → PASS, `cargo build -p coshell-app` 경고 없음.

---

### Task 4: AI가 일하는 동안의 독

**Files:**
- Modify: `ui_term.rs`, `app.rs`, `ai.rs`, `tests.rs`

**Interfaces — Produces:**
- `Chat::running_exec(&self) -> bool`: `ExecState::Running`인 실행이 있음.
- `ui_term::view`: 이 탭에서 `chat.running_exec()`이면 질문 모드여도 독은 `run_row`(비밀번호 가림 포함). `talk_only`는 그동안 `None`(원본 터미널이 보인다).
- `ui_term::ai_strip<'a>(app, tab) -> Option<El<'a>>`: 독 바로 위 한 줄. `chat.is_streaming()`이면 `working_label` + 중지 버튼(`Message::AiStop`). `tab.full_allow`(Task 5)면 경고색 "완전 허용" 버튼. 둘 다 아니면 `None`. 블록 뷰와 원본 터미널 양쪽에서 독의 모드와 상관없이 그린다.
- `Message::AiStop`: `chat.stop()` 전에 `running_exec()`이고 탭이 살아 있으면 세션에 `b"\x03"`을 쓴다.
- 포커스: AI 명령이 시작되면 `focus_run()`, `agent_done`에서 질문 모드가 이 탭에 열려 있으면 `focus_ask()`.

- [ ] **Step 1: 실패하는 테스트**

```rust
#[test] fn stop_interrupts_a_command_the_assistant_typed_but_not_a_reply() {
    // 쓰기를 기록하는 Sink 로 탭을 만든다. reply(.. "```bash\nls -al\n```") → AiStop → 기록에 0x03 이 있음.
    // 답변만 오는 중(실행 없음)에 AiStop → 0x03 없음.
}
#[test] fn the_stop_button_stays_when_the_question_dock_is_closed() {
    // 실행 중 AskCancel → ui 에서 "중지" 툴팁/버튼(id AI_STOP)을 클릭할 수 있음.
}
#[test] fn the_dock_takes_program_input_while_an_ai_command_runs() {
    // 질문 모드 + 실행 중 → ASK_INPUT 을 찾지 못하고 RUN_INPUT 을 찾음. AgentDone 뒤에는 반대.
}
```

- [ ] **Step 2–4:** FAIL 확인 → 구현 → `cargo test -p coshell-app` PASS.

---

### Task 5: 완전 허용 모드

**Files:**
- Modify: `assist.rs`, `app.rs`, `ai.rs`, `ui_ai.rs`, `ui.rs`(확인 창), `i18n/en.rs`, `tests.rs`

**Interfaces — Produces:**
- `assist::auto_runnable(cmd: &str, full: bool) -> bool`: `full`이면 위험도를 보지 않는다. 대화형·`-c` 없는 `ping`·빈칸은 언제나 false.
- `assist::Agent { Off, ReadOnly, Full }`; `assist::system_prompt(target: &str, agent: Agent)`. `Full`의 안내는 spec 6.5. `Ai::send`/`retry`/`request`/`stream`의 `agent: bool`을 `Agent`로 바꾼다.
- `Tab { full_allow: bool }`(기본 false, 저장 안 함). `CoShell::agent_mode(&self, tab: &Tab) -> Agent`: `!settings.ai_agent` → `Off`; `tab.full_allow && tab.env != Env::Prod` → `Full`; 아니면 `ReadOnly`.
- `Message::AiMode(TabId, Agent)`:
  - `Off`: `settings.ai_agent = false`, **모든 탭** `full_allow = false`, `state_dirty`.
  - `ReadOnly`: `settings.ai_agent = true`, 그 탭 `full_allow = false`, `state_dirty`.
  - `Full`: 운영 탭이면 아무 일도 없음. 아니면 `full_confirm = Some(id)`.
- `Message::FullAllowConfirm` / `FullAllowCancel`; `CoShell { full_confirm: Option<TabId> }`. 확인하면 `settings.ai_agent = true`, 그 탭 `full_allow = true`. `Message::AiAutoRun`은 없앤다.
- 확인 창(기존 확인 창 모양, 예: `close_confirm`): 제목 "완전 허용을 켤까요?", 본문 세 줄 — "AI가 변경·삭제 명령까지 묻지 않고 실행합니다." / "명령 출력에 섞인 글이 AI를 속여 명령을 실행시킬 수 있습니다." / "이 탭에만 적용되고, 탭을 닫거나 앱을 다시 켜면 꺼집니다." 버튼 "취소", "켜기".
- `ui_ai::dock_tools`: 체크박스 대신 `pick_list`(`끔`/`조회만`/`완전 허용`, `profile_pick`과 같은 모양). `Full`이면 글자와 테두리 `theme::WARN`. 운영 탭에서는 목록에 `완전 허용`을 넣지 않고 툴팁에 "운영 서버에서는 완전 허용을 쓸 수 없습니다".
- 상수: `AGENT_MAX_STEPS = 4`, `AGENT_MAX_STEPS_FULL = 20`, `AGENT_TIMEOUT = 20s`, `AGENT_TIMEOUT_FULL = 120s`. `watch_screen`에 `timeout: Duration` 인자.
- `agent_step`: `agent_mode`가 `Off`면 끝. 한도와 `auto_runnable(cmd, mode == Full)`.
- `watch_screen`의 "찾지 못함" 오류를 구분: `agent_done`이 `ExecState::Failed`에 넣되 `Exec`에 `typed: bool`을 두고, `agent_send`가 `typed`면 `[ran, but its output could not be read. Do not run it again; check its effect with a read-only command.]`, 아니면 `[could not run: …]`.

- [ ] **Step 1: 실패하는 테스트**

```rust
// assist.rs
#[test] fn full_allow_runs_changes_but_never_interactive_or_blank_commands() {
    assert!(!auto_runnable("sudo rm -rf /var/cache/nginx", false));
    assert!(auto_runnable("sudo rm -rf /var/cache/nginx", true));
    assert!(auto_runnable("df -h", false) && auto_runnable("df -h", true));
    for c in ["vim a.txt", "tail -f x.log", "ping host", "docker rm <container>"] {
        assert!(!auto_runnable(c, true), "{c}");
    }
}
#[test] fn the_full_prompt_says_changes_run_at_once() {
    assert!(system_prompt("local", Agent::Full).contains("run right away"));
    assert!(system_prompt("local", Agent::ReadOnly).contains("NOT run for you"));
}
// tests.rs
#[test] fn full_allow_needs_a_confirmation_and_stays_on_its_tab() {
    // AiMode(a, Full) → full_confirm == Some(a), full_allow false. FullAllowConfirm → a 만 true, 다른 탭과 새 탭은 false.
    // app.persisted() (app.rs:1482 근처의 저장 구조)에 full 관련 값이 없음: 저장한 설정으로 새 앱을 만들면 모든 탭 false.
}
#[test] fn turning_the_assistant_off_anywhere_clears_full_allow_everywhere() {
    // a: Full. AiMode(b, Off) → a.full_allow false. AiMode(b, ReadOnly) → a 여전히 false, agent_mode(a) == ReadOnly.
}
#[test] fn production_tabs_cannot_be_full_allow() {
    // env = Prod 인 탭: AiMode(id, Full) → full_confirm None. full_allow 를 직접 true 로 해도 agent_mode == ReadOnly.
}
#[test] fn full_allow_runs_a_destructive_command_by_itself_and_read_only_does_not() {
    // reply(.. "```bash\nrm -rf /tmp/x\n```"): ReadOnly → execs 비어 있음. Full → Running.
}
#[test] fn step_limits_are_4_and_20() { /* 숨김 턴 4개/20개 뒤에는 실행하지 않음 */ }
#[test] fn an_unreadable_result_tells_the_model_not_to_run_it_again() {
    // AgentDone(id, Err(..)) 뒤 숨김 턴의 sent 가 "ran, but its output could not be read" 를 포함.
}
```

- [ ] **Step 2–4:** FAIL 확인 → 구현 → `cargo test -p coshell-app` PASS.

---

### Task 6: 마무리 확인

- [ ] `cargo test --workspace` PASS, `cargo clippy -p coshell-app` 새 경고 없음.
- [ ] `i18n/en.rs`에 새 문자열이 모두 있는지(이미 있는 번역 누락 검사 테스트가 있으면 그것으로).
- [ ] spec의 2장 "실패로 보는 것" 네 줄을 하나씩 테스트 이름과 맞춰 본다.
- [ ] 앱을 실행해 보여 주기 전에 사용자에게 묻는다(실행 중인 앱을 죽이지 않는다).
