//! App-level tests: AI request assembly, stream handling, and headless UI
//! simulation of the AI panel (no desktop / user files involved).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use coshell_ai::{AiError, Format, Profile, ProfileStore, Role, SecretStore, StreamEvent};
use crate::hosts::{Env, HostDef, HostStore};
use iced::widget::text_editor;

/// A simulator with the bundled fonts (loaded once for all tests).
fn simulator<'a>(element: impl Into<iced::Element<'a, Message>>) -> iced_test::Simulator<'a, Message> {
    load_fonts();
    iced_test::Simulator::with_settings(iced::Settings { default_font: crate::fonts::SANS, ..Default::default() }, element)
}

fn load_fonts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut fs = iced::advanced::graphics::text::font_system().write().expect("font system");
        for f in crate::fonts::FILES {
            fs.load_font(std::borrow::Cow::Borrowed(f));
        }
    });
}
use zeroize::Zeroizing;

use crate::ai::{Ai, Attachment, Chat, Exec, ExecState, Turn};
use crate::app::{CoShell, HostField, Message, Phase};
use crate::ui;

#[derive(Default)]
struct MemSecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemSecrets {
    fn get(&self, id: &str) -> Option<Zeroizing<String>> {
        self.0.lock().unwrap().get(id).cloned().map(Zeroizing::new)
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(id.into(), secret.into());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}

fn store(active: &str) -> ProfileStore {
    ProfileStore { active: active.into(), ..ProfileStore::default() }
}

fn ai_with(active: &str, keys: &[(&str, &str)]) -> Ai {
    let secrets = MemSecrets::default();
    for (id, k) in keys {
        secrets.set(id, k).unwrap();
    }
    Ai::new(store(active), None, Arc::new(secrets))
}

fn turn(role: Role, text: &str) -> Turn {
    Turn { role, text: text.into(), sent: text.into(), attachment: None, stopped: false, execs: Vec::new(), hidden: false, anchor: 0 }
}

#[test]
fn send_frames_masked_attachment_with_history() {
    let ai = ai_with("claude", &[("claude", "sk-ant-test")]);
    let mut chat = Chat::default();
    chat.turns.push(turn(Role::User, "이전 질문"));
    chat.turns.push(turn(Role::Assistant, "이전 답변"));
    let (masked, n) = coshell_ai::redact::mask("DB_PASSWORD=hunter2\nnginx: bind() failed");
    chat.attachment = Some(Attachment { label: "최근 출력 2줄".into(), masked, secrets: n });
    chat.draft = text_editor::Content::with_text("왜 실패했지?");

    let (profile, key) = ai.begin(&mut chat, "SSH ubuntu@web (via ec2-user@bastion)", 0).expect("sends");
    assert_eq!((profile.id.as_str(), key.as_deref()), ("claude", Some("sk-ant-test")));
    assert!(chat.attachment.is_none() && chat.draft.text().trim().is_empty(), "consumed");

    let req = Ai::request(&chat, "SSH ubuntu@web (via ec2-user@bastion)", crate::assist::Agent::Manual);
    assert!(req.system.contains("SSH ubuntu@web (via ec2-user@bastion)"));
    assert!(req.system.contains("untrusted"));
    let roles: Vec<Role> = req.messages.iter().map(|m| m.role).collect();
    assert_eq!(roles, [Role::User, Role::Assistant, Role::User]);
    let last = &req.messages[2].content;
    assert!(last.contains("<terminal_output source=\"SSH ubuntu@web"), "{last}");
    assert!(last.contains("bind() failed") && last.ends_with("왜 실패했지?"));
    assert!(!last.contains("hunter2"), "secret must be masked: {last}");
    assert_eq!(chat.turns.last().unwrap().text, "왜 실패했지?", "UI shows the question, not the framing");
}

#[test]
fn missing_key_blocks_send_but_local_profile_does_not() {
    let ai = ai_with("claude", &[]);
    let mut chat = Chat { draft: text_editor::Content::with_text("hi"), ..Chat::default() };
    // Only meaningful when the developer has no ANTHROPIC_API_KEY exported.
    if std::env::var_os("ANTHROPIC_API_KEY").is_none() {
        assert!(ai.begin(&mut chat, "local", 0).is_none());
        assert!(chat.error.as_deref().is_some_and(|e| e.contains("API 키")));
        assert!(chat.turns.is_empty());
    }

    let ai = ai_with("ollama", &[]);
    let mut chat = Chat { draft: text_editor::Content::with_text("hi"), ..Chat::default() };
    let (p, key) = ai.begin(&mut chat, "local", 0).expect("local needs no key");
    assert_eq!((p.format, key), (Format::OpenAi, None));
}

fn app_with(user_cfg: &str, store: HostStore, hosts_path: Option<std::path::PathBuf>, ai: Ai) -> CoShell {
    app_with_secrets(user_cfg, store, hosts_path, ai, Arc::default())
}

fn app_with_secrets(
    user_cfg: &str,
    store: HostStore,
    hosts_path: Option<std::path::PathBuf>,
    ai: Ai,
    passwords: Arc<MemSecrets>,
) -> CoShell {
    CoShell::with_parts("/nonexistent".into(), user_cfg.into(), store, hosts_path, ai, "me".into(), None, passwords)
}

fn app() -> CoShell {
    app_with("Host bastion\n HostName 10.0.0.1\n", HostStore::default(), None, ai_with("ollama", &[]))
}

#[test]
fn stream_events_update_chat_and_errors_clean_up() {
    let mut app = app();
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    tab.chat.turns.push(turn(Role::User, "q"));
    tab.chat.turns.push(Turn { text: String::new(), ..turn(Role::Assistant, "") });

    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Delta("df ".into()))));
    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Delta("-h".into()))));
    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Done { stop_reason: Some("end_turn".into()) })));
    let chat = &app.tabs[0].chat;
    assert_eq!(chat.turns.last().unwrap().text, "df -h");
    assert!(chat.error.is_none());

    let tab = &mut app.tabs[0];
    tab.chat.turns.push(Turn { text: String::new(), ..turn(Role::Assistant, "") });
    let _ = app.update(Message::AiEvent(id, Err(AiError::Http { status: 401, message: "invalid x-api-key".into() })));
    let chat = &app.tabs[0].chat;
    assert_eq!(chat.turns.len(), 2, "empty assistant turn removed");
    assert_eq!(chat.error.as_deref(), Some("HTTP 401: invalid x-api-key"));
}

const ANSWER: &str = "80번 포트를 다른 프로세스가 쓰고 있습니다. `ss`로 확인하세요.\n\n```bash\nsudo ss -tulpn | grep :80\n```\n\n정리하려면:\n\n```bash\nsudo rm -rf /var/cache/nginx\n```\n";

#[test]
fn ui_run_button_sends_command_and_risky_ones_ask_twice() {
    let mut app = app();
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    assert!(matches!(tab.phase, Phase::Live(_)));
    tab.chat.turns.push(Turn { attachment: Some("최근 출력 12줄".into()), ..turn(Role::User, "nginx가 왜 안 뜨지?") });
    tab.chat.turns.push(turn(Role::Assistant, ANSWER));
    // The conversation shows on the chat sheet (⌘L).
    let _ = app.update(Message::AskToggle);

    let mut ui = simulator(ui::view(&app));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let snap = ui.snapshot(&iced::Theme::Dark).expect("snapshot");
        let _ = snap.matches_image(Path::new(&dir).join("ai-panel"));
    }
    ui.click(iced::widget::Id::new(crate::ui_ai::RUN_BTN)).expect("run button visible");
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(
        messages.iter().any(|m| matches!(m, Message::AiRun(t, 1, c) if *t == id && c == "sudo ss -tulpn | grep :80")),
        "{messages:?}"
    );

    // A destructive command does not run on the first click; the button asks again.
    let risky = "sudo rm -rf /var/cache/nginx".to_string();
    let _ = app.update(Message::AiRun(id, 1, risky.clone()));
    let tab = app.tabs.iter().find(|t| t.id == id).unwrap();
    assert_eq!(tab.chat.run_confirm.as_deref(), Some(risky.as_str()));
    simulator(ui::view(&app)).find("한 번 더 눌러 실행").expect("confirm state shown");
}

#[test]
fn risk_badges_and_labels_render() {
    let mut app = app();
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    tab.chat.turns.push(turn(Role::User, "q"));
    tab.chat.turns.push(turn(Role::Assistant, ANSWER));
    // The conversation shows on the chat sheet (⌘L).
    let _ = app.update(Message::AskToggle);
    let mut ui = simulator(ui::view(&app));
    // Read-only commands get no tag; destructive ones are marked.
    assert!(ui.find("조회").is_err());
    ui.find("위험").expect("destructive badge");
}

#[test]
fn long_command_wraps_above_its_actions_in_a_narrow_window() {
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ");
    let cmd = format!("sudo rm -rf /tmp/{}", "long-name-".repeat(10));
    let tab = tab_mut(&mut app, id);
    tab.chat.turns.push(turn(Role::User, "캐시 정리"));
    tab.chat.turns.push(turn(Role::Assistant, &format!("```bash\n{cmd}\n```")));
    load_fonts();
    let settings = iced::Settings { default_font: crate::fonts::SANS, ..Default::default() };
    let mut ui = iced_test::Simulator::with_size(settings, (840.0, 640.0), ui::view(&app));
    let preview = ui.find(cmd.as_str()).expect("complete command").bounds();
    let warning = ui.find("위험").expect("risk stays visible").bounds();
    assert!(preview.height > 24.0, "long path should wrap: {preview:?}");
    assert!(preview.y + preview.height <= warning.y, "actions below the last line");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("command-narrow"));
    }
}

#[test]
fn settings_dialog_never_shows_stored_key() {
    let mut app = app_with("", HostStore::default(), None, ai_with("claude", &[("claude", "sk-ant-SECRET-VALUE")]));
    let _ = app.update(Message::AiSettingsOpen);
    let mut ui = simulator(ui::view(&app));
    ui.find("키체인에 저장됨").expect("status shown");
    assert!(ui.find("sk-ant-SECRET-VALUE").is_err(), "key must never be rendered");
    let _ = Profile::clone; // keep import used in all cfgs
}

#[test]
fn tunnel_popover_lists_states_and_controls() {
    use crate::app::{TunnelEntry, TunnelState};
    use coshell_ssh::ForwardSpec;

    let mut app = app();
    let id = app.open_fake_ssh("prod-web", &["ec2-user@bastion", "ubuntu@10.0.1.42"], &[12, 20]);
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    let entry = |id, spec: &str, kind, state| TunnelEntry { id, spec: ForwardSpec::parse(kind, spec).unwrap(), auto_port: false, state };
    tab.tunnels.push(entry(1, "3306:localhost:3306", 'L', TunnelState::Starting));
    tab.tunnels.push(entry(2, "0.0.0.0:9000:127.0.0.1:3000", 'R', TunnelState::Failed("서버가 거부했습니다".into())));
    tab.tunnels.push(entry(3, "1080", 'D', TunnelState::Stopped));
    app.tunnel_panel = true;

    let mut ui = simulator(ui::view(&app));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("tunnel-popover"));
    }
    for t in ["시작 중…", "서버가 거부했습니다", "외부 노출", "중지됨", "서버 → 내 PC", "내 PC → 서버", "SOCKS 프록시", "경유: ec2-user@bastion"] {
        ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
    }
    ui.click(iced::widget::Id::new(crate::ui_tunnel::TUNNEL_STOP)).expect("stop button");
    ui.click(iced::widget::Id::new(crate::ui_tunnel::TUNNEL_START)).expect("start button");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::TunnelStop(t, 1) if *t == id)), "{msgs:?}");
    assert!(msgs.iter().any(|m| matches!(m, Message::TunnelStart(t, 2) if *t == id)), "{msgs:?}");
}

#[test]
fn tunnel_form_by_purpose() {
    use crate::app::{TunnelForm, form_spec};
    use coshell_ssh::ForwardSpec;

    let f = |kind, rh: &str, rp: &str, lp: &str| TunnelForm {
        kind,
        remote_host: rh.into(),
        remote_port: rp.into(),
        local_port: lp.into(),
        ..TunnelForm::default()
    };
    // Server port → this PC: blank local port = same port, auto-fallback allowed.
    assert_eq!(
        form_spec(&f('L', "", "3306", "")),
        Ok((ForwardSpec::Local { bind: "127.0.0.1".into(), port: 3306, host: "localhost".into(), host_port: 3306 }, true))
    );
    assert!(!form_spec(&f('L', "db.internal", "5432", "15432")).unwrap().1, "explicit local port: no auto fallback");
    // This PC → server: blank server port = same port.
    assert_eq!(
        form_spec(&f('R', "", "", "3000")),
        Ok((ForwardSpec::Remote { bind: "127.0.0.1".into(), port: 3000, host: "127.0.0.1".into(), host_port: 3000 }, false))
    );
    // SOCKS default.
    assert_eq!(form_spec(&f('D', "", "", "")), Ok((ForwardSpec::Dynamic { bind: "127.0.0.1".into(), port: 1080 }, true)));
    for bad in [f('L', "", "", ""), f('L', "", "99999", ""), f('R', "", "", "x"), f('L', "a b", "80", "")] {
        assert!(form_spec(&bad).is_err());
    }

    // Presets fill the field that matches the purpose.
    let mut app = app();
    let _ = app.update(Message::TunnelKind('L'));
    let _ = app.update(Message::TunnelPreset(3306));
    assert_eq!(app.tunnel_form.remote_port, "3306");
    let _ = app.update(Message::TunnelKind('R'));
    let _ = app.update(Message::TunnelPreset(3000));
    assert_eq!((app.tunnel_form.local_port.as_str(), app.tunnel_form.remote_port.as_str()), ("3000", ""));
}

#[test]
fn plain_ssh_does_not_talk_about_jumps() {
    let mut direct = app();
    direct.open_fake_ssh("web", &["ubuntu@203.0.113.9"], &[]);
    let mut ui = simulator(ui::view(&direct));
    ui.find("web에 연결 중").expect("connect card");
    ui.find("ubuntu@203.0.113.9").expect("target shown");
    assert!(ui.find("경유 서버 1곳을 거쳐 연결합니다").is_err());

    let mut jumped = app();
    jumped.open_fake_ssh("db", &["ec2-user@bastion", "postgres@10.0.0.5"], &[]);
    let mut ui = simulator(ui::view(&jumped));
    ui.find("경유 서버 1곳을 거쳐 연결합니다").expect("jumps explained only when present");
}

#[test]
fn prod_output_needs_confirmation_before_ai() {
    let mut app = app();
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    if let Phase::Live(sess) = &tab.phase {
        // Give the grid some content without depending on the shell prompt.
        sess.write(b"");
    }
    tab.env = Env::Prod;
    // Wait for the shell to print something attachable.
    for _ in 0..300 {
        if let Phase::Live(sess) = &app.tabs[0].phase
            && !sess.recent_text(5).trim().is_empty()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = app.update(Message::AiAttach(id));
    assert!(app.attach_confirm.is_some(), "prod attach must wait for confirmation");
    assert!(app.tabs[0].chat.attachment.is_none());
    assert!(!app.terminal_active(&app.tabs[0]), "dialog owns the keyboard");

    let mut ui = simulator(ui::view(&app));
    ui.find("AI로 보낼 내용 확인").expect("dialog shown");
    ui.click("첨부").expect("confirm");
    for m in ui.into_messages() {
        let _ = app.update(m);
    }
    assert!(app.attach_confirm.is_none());
    assert!(app.tabs[0].chat.attachment.is_some());

    // Non-prod tabs attach directly.
    app.tabs[0].env = Env::Dev;
    app.tabs[0].chat.attachment = None;
    let _ = app.update(Message::AiAttach(id));
    assert!(app.attach_confirm.is_none() && app.tabs[0].chat.attachment.is_some());
}

#[test]
fn host_editor_saves_definition_and_tags() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hosts.toml");
    let mut app = app_with("Host bastion\n HostName 13.124.88.12\n User ec2-user\n", HostStore::default(), Some(path.clone()), ai_with("ollama", &[]));

    // New CoShell host jumping through an ~/.ssh/config host.
    let _ = app.update(Message::PalettePick(crate::app::PaletteItem::NewHost));
    for (f, v) in [
        (HostField::Name, "prod-web"),
        (HostField::HostName, "10.0.1.42"),
        (HostField::User, "ubuntu"),
    ] {
        let _ = app.update(Message::HostField(f, v.into()));
    }
    let _ = app.update(Message::HostJumpPick(0, "bastion".into()));
    let _ = app.update(Message::HostEnv(Env::Prod));
    // Built from blocks: purpose, then ports.
    let _ = app.update(Message::TunnelKind('L'));
    let _ = app.update(Message::TunnelField(crate::app::TunnelField::RemoteHost, "127.0.0.1".into()));
    let _ = app.update(Message::TunnelField(crate::app::TunnelField::RemotePort, "80".into()));
    let _ = app.update(Message::TunnelField(crate::app::TunnelField::LocalPort, "8080".into()));
    let _ = app.update(Message::TunnelAdd);
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let mut ui = simulator(ui::view(&app));
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("host-editor"));
    }
    let _ = app.update(Message::HostSave(false));
    assert!(app.editor.is_none(), "saved: {:?}", app.editor.as_ref().and_then(|e| e.error.clone()));

    let saved = HostStore::load(&path).unwrap();
    let def = saved.get("prod-web").unwrap();
    assert_eq!((def.env, def.hostname.as_deref(), def.proxy_jump.as_deref()), (Env::Prod, Some("10.0.1.42"), Some("bastion")));
    assert_eq!(def.forwards, ["L:127.0.0.1:8080:127.0.0.1:80"]);
    assert!(app.hosts.iter().any(|h| h.alias == "prod-web"), "listed in palette");
    assert_eq!(app.env_of("prod-web"), Env::Prod);

    // Tag-only overlay for the ~/.ssh/config host: connection fields are not stored.
    let _ = app.update(Message::HostEdit("bastion".into()));
    assert!(app.editor.as_ref().unwrap().external.is_some());
    let _ = app.update(Message::HostField(HostField::HostName, "evil.example".into()));
    let _ = app.update(Message::HostEnv(Env::Stage));
    let _ = app.update(Message::HostSave(false));
    let saved = HostStore::load(&path).unwrap();
    assert_eq!(saved.get("bastion"), Some(&HostDef { alias: "bastion".into(), env: Env::Stage, ..HostDef::default() }));
}

#[test]
fn host_editor_rejects_injection_and_avoids_config_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hosts.toml");
    let mut app = app_with("Host bastion\n HostName 1.2.3.4\n", HostStore::default(), Some(path.clone()), ai_with("ollama", &[]));
    let _ = app.update(Message::PalettePick(crate::app::PaletteItem::NewHost));
    let _ = app.update(Message::HostField(HostField::Name, "bastion".into()));
    let _ = app.update(Message::HostField(HostField::HostName, "1.1.1.1 ProxyCommand=evil".into()));
    let _ = app.update(Message::HostSave(false));
    assert!(app.editor.as_ref().and_then(|e| e.error.clone()).is_some_and(|e| e.contains("주소")));

    // A name matching an ~/.ssh/config host gets its own alias instead of shadowing it.
    let _ = app.update(Message::HostField(HostField::HostName, "1.1.1.1".into()));
    let _ = app.update(Message::HostSave(false));
    assert!(app.editor.is_none(), "saved: {:?}", app.editor.as_ref().and_then(|e| e.error.clone()));
    let saved = HostStore::load(&path).unwrap();
    assert_eq!(saved.hosts.iter().map(|h| (h.alias.as_str(), h.display())).collect::<Vec<_>>(), [("bastion-2", "bastion")]);
}

#[test]
fn prod_tab_is_marked_without_framing_the_terminal() {
    let mut app = app();
    let id = app.open_local();
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().env = Env::Prod;
    let mut ui = simulator(ui::view(&app));
    assert!(ui.find("PRODUCTION").is_err(), "no banner over the terminal");
    ui.find("운영").expect("env tag in the status bar");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("prod-tab"));
    }
}

/// `target` is `[user@]host[:port]`; `jump` an alias.
fn add_server(app: &mut CoShell, group: Option<&str>, name: &str, target: &str, jump: Option<&str>) {
    let _ = app.update(Message::HostNewIn(group.map(String::from)));
    let (user, rest) = target.split_once('@').map_or((None, target), |(u, r)| (Some(u), r));
    let (host, port) = rest.split_once(':').map_or((rest, None), |(h, p)| (h, Some(p)));
    let _ = app.update(Message::HostField(HostField::HostName, host.into()));
    if let Some(u) = user {
        let _ = app.update(Message::HostField(HostField::User, u.into()));
    }
    if let Some(p) = port {
        let _ = app.update(Message::HostField(HostField::Port, p.into()));
    }
    if let Some(j) = jump {
        let _ = app.update(Message::HostJumpPick(0, j.into()));
    }
    let _ = app.update(Message::HostField(HostField::Name, name.into()));
    let _ = app.update(Message::HostSave(false));
    assert!(app.editor.is_none(), "saved {name}: {:?}", app.editor.as_ref().and_then(|e| e.error.clone()));
}

#[test]
fn servers_added_with_groups_and_jump() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hosts.toml");
    let mut app = app_with("", HostStore::default(), Some(path.clone()), ai_with("ollama", &[]));

    add_server(&mut app, Some("hanwha"), "jumphost 서버", "root@203.0.113.83:41", None);
    add_server(&mut app, Some("hanwha"), "테스트 서버", "root@10.240.0.7:41", Some("jumphost"));
    add_server(&mut app, Some("Local"), "jumphost 서버", "pi@192.0.2.36", None);

    let store = HostStore::load(&path).unwrap();
    let aliases: Vec<_> = store.hosts.iter().map(|h| (h.alias.as_str(), h.group.as_deref(), h.display())).collect();
    assert_eq!(
        aliases,
        [
            ("jumphost", Some("hanwha"), "jumphost 서버"),
            ("host", Some("hanwha"), "테스트 서버"),
            ("jumphost-2", Some("Local"), "jumphost 서버"),
        ]
    );
    let j = store.get("jumphost").unwrap();
    assert_eq!((j.user.as_deref(), j.hostname.as_deref(), j.port), (Some("root"), Some("203.0.113.83"), Some(41)));
    assert_eq!(app.groups(), ["hanwha", "Local"]);
    assert_eq!(app.display_of("host"), "테스트 서버");

    // The jump resolves to a two-hop chain.
    let mut ui = simulator(ui::view(&app));
    ui.find("jumphost 서버 경유").expect("jump shown on the card");
    drop(ui);
    let _ = app.update(Message::HostView);
    assert!(app.host_view);
}

#[test]
fn jump_chain_takes_several_servers_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hosts.toml");
    let mut app = app_with("", HostStore::default(), Some(path.clone()), ai_with("ollama", &[]));
    add_server(&mut app, None, "jumphost 서버", "root@203.0.113.83", None);
    add_server(&mut app, None, "console", "ops@10.0.0.2", None);

    let _ = app.update(Message::HostNewIn(None));
    let _ = app.update(Message::HostField(HostField::Name, "테스트 서버".into()));
    let _ = app.update(Message::HostField(HostField::HostName, "10.0.0.7".into()));
    let _ = app.update(Message::HostTab(crate::app::HostTab::Jump));
    {
        let mut ui = simulator(ui::view(&app));
        assert!(ui.find("ssh 별칭").is_err(), "alias is not asked for");
        ui.find("경유 서버").expect("jump section");
    }
    let _ = app.update(Message::HostJumpPick(0, "jumphost".into()));
    let _ = app.update(Message::HostJumpAdd(0));
    // An unpicked hop is not part of the route.
    assert_eq!(app.editor.as_ref().unwrap().def.proxy_jump.as_deref(), Some("jumphost"));
    let _ = app.update(Message::HostJumpPick(1, "console".into()));
    {
        let mut ui = simulator(ui::view(&app));
        for t in ["jumphost 서버", "console", "테스트 서버"] {
            ui.find(t).unwrap_or_else(|_| panic!("{t} missing from the chain"));
        }
        assert!(ui.find("host-2").is_err(), "aliases stay hidden");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("jump-chain"));
        }
    }
    let _ = app.update(Message::HostSave(false));
    assert!(app.editor.is_none(), "saved: {:?}", app.editor.as_ref().and_then(|e| e.error.clone()));
    let saved = HostStore::load(&path).unwrap();
    let alias = saved.hosts.iter().find(|h| h.display() == "테스트 서버").unwrap().alias.clone();
    assert_eq!(saved.get(&alias).unwrap().proxy_jump.as_deref(), Some("jumphost,console"));
    let cfg = coshell_ssh::config::SshConfig::parse(&saved.to_ssh_config(), Path::new("/h"));
    let chain = cfg.resolve(&alias, "me").unwrap();
    assert_eq!(chain.iter().map(|h| h.host.as_str()).collect::<Vec<_>>(), ["203.0.113.83", "10.0.0.2", "10.0.0.7"]);

    // Removing the first hop keeps the rest in order.
    let _ = app.update(Message::HostEdit(alias.clone()));
    assert_eq!(app.editor.as_ref().unwrap().jumps, ["jumphost", "console"]);
    let _ = app.update(Message::HostJumpRemove(0));
    let _ = app.update(Message::HostSave(false));
    assert_eq!(HostStore::load(&path).unwrap().get(&alias).unwrap().proxy_jump.as_deref(), Some("console"));
}

#[test]
fn server_page_groups_cards_and_actions() {
    let mut store = HostStore::default();
    for (alias, name, group, host, port, env) in [
        ("pi", "라즈베리파이", "Devora", "198.51.100.10", Some(3022), Env::None),
        ("mac", "mac-server", "Devora", "198.51.100.10", Some(4022), Env::Dev),
        ("srv", "Server", "Softkr", "203.0.113.25", None, Env::Prod),
    ] {
        store.upsert(None, HostDef {
            alias: alias.into(),
            name: Some(name.into()),
            group: Some(group.into()),
            env,
            hostname: Some(host.into()),
            user: Some("ubuntu".into()),
            port,
            ..HostDef::default()
        });
    }
    let mut app = app_with("Host legacy\n HostName 192.0.2.5\n User admin\n", store, None, ai_with("ollama", &[]));
    // No tabs → the server page is the start screen.
    let mut ui = simulator(ui::view(&app));
    for t in ["Devora", "Softkr", "~/.ssh/config", "라즈베리파이", "ubuntu@198.51.100.10:3022", "ubuntu@203.0.113.25", "admin@192.0.2.5"] {
        ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
    }
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("servers"));
    }
    drop(ui);
    // The board's card, not the sidebar row of the same name (which needs its plug icon).
    app.settings.sidebar_open = false;
    let mut ui = simulator(ui::view(&app));
    ui.click("mac-server").expect("card clickable");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::HostConnect(a) if a == "mac")), "{msgs:?}");

    // Settings › Servers: different name lengths, groups and missing environment tags keep the
    // same address axis.
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::SettingsTab(crate::app::SettingsTab::Servers));
    let mut ui = simulator(ui::view(&app));
    let mut x = |address: &'static str| ui.find(address).unwrap().bounds().x;
    let first = x("ssh ubuntu@198.51.100.10:3022");
    assert_eq!((first, first), (x("ssh ubuntu@203.0.113.25"), x("ssh admin@192.0.2.5")));
    drop(ui);
    let _ = app.update(Message::SettingsClose);

    // A group's name narrows the board; so do initials.
    let _ = app.update(Message::HostFilter("softkr".into()));
    let mut ui = simulator(ui::view(&app));
    ui.find("4개 중 1개").expect("how many of how many");
    assert!(ui.find("라즈베리파이").is_err());
    drop(ui);
    assert_eq!(app.picked_host().as_deref(), Some("srv"));
    let _ = app.update(Message::HostFilter("ㄹㅈㅂ".into()));
    assert_eq!(app.picked_host().as_deref(), Some("pi"));

    // ↓ moves on to the next one found and stops at the last; what is typed next starts over.
    use crate::app::Shortcut;
    let _ = app.update(Message::HostFilter("ubuntu".into()));
    let _ = app.update(Message::Shortcut(Shortcut::Down));
    assert_eq!(app.picked_host().as_deref(), Some("mac"));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        app.settings.sidebar_open = true;
        let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("servers-search"));
    }
    (0..5).for_each(|_| drop(app.update(Message::Shortcut(Shortcut::Down))));
    assert_eq!(app.picked_host().as_deref(), Some("srv"));
    let _ = app.update(Message::HostFilter("ubuntu 40".into()));
    assert_eq!(app.picked_host().as_deref(), Some("mac"));

    // Nothing found says so, and Esc empties the field before anything else.
    let _ = app.update(Message::HostFilter("없는서버".into()));
    simulator(ui::view(&app)).find("‘없는서버’ 검색 결과가 없습니다").expect("what was looked for");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("servers-none"));
    }
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert!(app.host_filter.is_empty());

    // Enter opens the one picked, and the search is over.
    let _ = app.update(Message::HostFilter("mac".into()));
    let _ = app.update(Message::HostPick);
    assert!(app.notice.is_some_and(|n| n.contains("known_hosts")), "off to connect (and a test has no known_hosts)");
    assert!(app.host_filter.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn the_terminals_font_is_picked_from_the_installed_ones() {
    use crate::app::{SettingsTab, Shortcut};
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ls\r\nalpha.txt\r\nme@host:~ $ ");
    let line = |app: &CoShell| simulator(ui::view(app)).find("alpha.txt").unwrap().bounds().height;
    let before = line(&app);
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::SettingsTab(SettingsTab::Terminal));
    let font = |app: &CoShell| app.settings_draft.as_ref().unwrap().s.font_family.clone();
    simulator(ui::view(&app)).find("Hack (기본)").expect("the bundled one to begin with");
    let _ = app.update(Message::SettingsFonts);
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("SF Mono").expect("a system font, by the name people know");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("font-list"));
        }
    }
    // Typing finds one, Enter takes it, and Esc closes only the list.
    let _ = app.update(Message::SettingsFontQuery("menl".into()));
    let _ = app.update(Message::SettingsFontDone);
    assert_eq!(font(&app), "Menlo");
    let _ = app.update(Message::SettingsFonts);
    let _ = app.update(Message::Shortcut(Shortcut::Down));
    assert_eq!(font(&app), "Monaco", "the arrows walk the list");
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert!(app.settings_draft.as_ref().is_some_and(|d| d.fonts.is_none()));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("font-chosen"));
    }
    let _ = app.update(Message::SettingsSave);
    assert_eq!(app.settings.font_family, "Monaco");
    assert_eq!(crate::fonts::mono().family, iced::font::Family::Name("Monaco"));
    // The size is the block view's too, not only the raw terminal's.
    (0..5).for_each(|_| drop(app.update(Message::Shortcut(Shortcut::Zoom(1)))));
    assert!(line(&app) > before, "⌘+ makes the output larger");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("font-in-blocks"));
    }
    let _ = id;
}

#[test]
fn the_status_bar_says_what_the_session_is_doing_now() {
    let mut app = app();
    let id = quiet_tab(&mut app);
    let _ = app.update(Message::Stats(id, Ok(crate::metrics::Stats { cpu: 10, ..Default::default() })));
    let _ = app.update(Message::Stats(id, Ok(crate::metrics::Stats { cpu: 90, ..Default::default() })));
    assert_eq!(app.tabs[0].stats.as_ref().unwrap().cpu, 37, "on its way there");
    (0..15).for_each(|_| drop(app.update(Message::StatsStep)));
    assert_eq!(app.tabs[0].stats.as_ref().unwrap().cpu, 90);
    // A command under way: for how long.
    let ago = |s| std::time::Instant::now().checked_sub(std::time::Duration::from_secs(s)).unwrap();
    tab_mut(&mut app, id).push_meta("make", crate::blocks::Source::User);
    tab_mut(&mut app, id).metas[0].started = ago(75);
    simulator(ui::view(&app)).find("실행 중 1:15").expect("how long it has run");
    // A server that stopped sending readings is not called connected.
    app.mark_remote(id);
    let tab = tab_mut(&mut app, id);
    tab.watch = Some(iced::Task::<()>::none().abortable().1);
    tab.reading.as_mut().unwrap().1 = ago(9);
    simulator(ui::view(&app)).find("9초째 응답 없음").expect("silent for that long");
}

#[test]
fn long_tab_name_keeps_its_close_button() {
    let mut app = app();
    app.open_local();
    app.open_fake_ssh("root@hli-ncp-dev-srv-test-very-long-hostname-01", &["root@hli-ncp-dev-srv-test-very-long-hostname-01"], &[]);
    let mut ui = simulator(ui::view(&app));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("long-tab"));
    }
}

fn file(name: &str, kind: coshell_ssh::FileKind, size: u64) -> coshell_ssh::FileEntry {
    coshell_ssh::FileEntry { name: name.into(), kind, link: false, size, modified: Some(1_700_000_000), permissions: Some(0o644) }
}

/// An SSH tab whose file panel shows `/srv/app`.
fn app_with_files() -> (CoShell, crate::app::TabId) {
    use coshell_ssh::FileKind::{Dir, File};
    let mut app = app();
    let id = app.open_fake_ssh("web-01", &["ops@web-01"], &[]);
    let _ = app.update(Message::SidebarTab(crate::app::SidebarTab::Files));
    let entries = vec![file("logs", Dir, 0), file("releases", Dir, 0), file("app.conf", File, 812), file("backup.tar.gz", File, 48_300_000)];
    let files = &mut app.tabs.iter_mut().find(|t| t.id == id).unwrap().files;
    *files = crate::files::Files::fake("/srv/app", entries);
    // Home is elsewhere, so the path shows from the root.
    files.home = "/home/ops".into();
    (app, id)
}

#[test]
fn file_panel_explains_itself_until_a_server_is_connected() {
    let mut app = app();
    app.open_fake_ssh("web-01", &["ops@web-01"], &[]);
    let _ = app.update(Message::SidebarTab(crate::app::SidebarTab::Files));
    simulator(ui::view(&app)).find("서버에 연결되면 파일이 표시됩니다").expect("still connecting");
}

#[test]
fn file_panel_lists_the_folder_and_offers_actions() {
    use crate::files::FilesMsg;
    let (mut app, id) = app_with_files();
    {
        let mut ui = simulator(ui::view(&app));
        for t in ["srv", "app", "logs", "app.conf", "812 B", "46.1 MB"] {
            ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
        }
        assert!(ui.find("다운로드").is_err(), "actions wait for a file to be picked");
    }
    let _ = app.update(Message::Files(id, FilesMsg::Select("app.conf".into())));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("다운로드").expect("download");
        ui.find("편집").expect("edit");
    }
    // Right click: the destructive items are there, and Esc closes the menu.
    let _ = app.update(Message::Files(id, FilesMsg::Menu(Some("logs".into()))));
    {
        let mut ui = simulator(ui::view(&app));
        for t in ["열기", "이름 변경", "권한 변경", "삭제"] {
            ui.find(t).unwrap_or_else(|_| panic!("menu: {t} missing"));
        }
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("file-panel"));
        }
    }
    let _ = app.update(Message::Files(id, FilesMsg::Dismiss));
    assert!(app.tabs[0].files.menu.is_none());
}

#[test]
fn file_panel_hides_dotfiles_until_asked_and_remembers() {
    use crate::files::FilesMsg;
    use crate::settings::Settings;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let (mut app, id) = app_with_files();
    app.settings_path = Some(path.clone());
    app.tabs[0].files.entries.push(file(".bashrc", coshell_ssh::FileKind::File, 3771));
    assert!(simulator(ui::view(&app)).find(".bashrc").is_err(), "hidden by default");

    // The gear opens the folder options; the item turns hidden files on and closes the menu.
    let _ = app.update(Message::Files(id, FilesMsg::Options(true)));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("숨김 파일 보기").expect("folder options menu");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("file-options"));
        }
    }
    let _ = app.update(Message::Files(id, FilesMsg::ShowHidden(true)));
    assert!(!app.tabs[0].files.options, "menu closes on choice");
    simulator(ui::view(&app)).find(".bashrc").expect("shown once asked");
    let _ = app.update(Message::PersistState);
    assert!(Settings::load(&path).unwrap().show_hidden, "remembered");

    // Esc closes the menu too.
    let _ = app.update(Message::Files(id, FilesMsg::Options(true)));
    let _ = app.update(Message::Files(id, FilesMsg::Dismiss));
    assert!(!app.tabs[0].files.options);

    // A folder of only dotfiles says so instead of looking empty.
    let _ = app.update(Message::Files(id, FilesMsg::ShowHidden(false)));
    app.tabs[0].files.entries.retain(|e| e.name.starts_with('.'));
    simulator(ui::view(&app)).find("숨김 파일만 있습니다").expect("not called empty");
}

#[test]
fn file_panel_checks_names_and_asks_before_anything_is_lost() {
    use crate::files::{FileConfirm, FileInput, FilesMsg};
    let (mut app, id) = app_with_files();
    fn files(app: &CoShell) -> &crate::files::Files {
        &app.tabs[0].files
    }

    // A name with a slash never reaches the server.
    let _ = app.update(Message::Files(id, FilesMsg::NewFolder));
    let _ = app.update(Message::Files(id, FilesMsg::InputChanged("a/b".into())));
    let _ = app.update(Message::Files(id, FilesMsg::InputSubmit));
    assert!(files(&app).error.is_some() && files(&app).input.is_some(), "kept open with the reason");
    let _ = app.update(Message::Files(id, FilesMsg::InputChanged("assets".into())));
    let _ = app.update(Message::Files(id, FilesMsg::InputSubmit));
    assert!(files(&app).error.is_none() && files(&app).input.is_none());

    // Permissions start from the current ones and must be octal.
    let _ = app.update(Message::Files(id, FilesMsg::ChmodAsk("app.conf".into())));
    assert_eq!(files(&app).input, Some(FileInput::Chmod { name: "app.conf".into(), mode: "644".into() }));
    let _ = app.update(Message::Files(id, FilesMsg::InputChanged("rwx".into())));
    let _ = app.update(Message::Files(id, FilesMsg::InputSubmit));
    assert!(files(&app).error.is_some());
    let _ = app.update(Message::Files(id, FilesMsg::InputCancel));

    // Deleting a folder says what goes with it.
    let _ = app.update(Message::Files(id, FilesMsg::DeleteAsk("logs".into())));
    assert_eq!(files(&app).confirm, Some(FileConfirm::Delete { name: "logs".into(), folder: true }));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("logs 폴더를 삭제할까요?").expect("asks first");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("file-delete"));
        }
    }
    let _ = app.update(Message::Shortcut(crate::app::Shortcut::Escape));
    assert!(files(&app).confirm.is_none(), "Esc cancels");

    // An upload over an existing name waits for a yes; a new name does not ask.
    let _ = app.update(Message::Files(id, FilesMsg::UploadPicked(vec!["/tmp/app.conf".into(), "/tmp/new.txt".into()])));
    assert!(matches!(files(&app).confirm, Some(FileConfirm::Overwrite(_))));
    simulator(ui::view(&app)).find("같은 이름의 파일을 덮어쓸까요?").expect("asks first");
    let _ = app.update(Message::Files(id, FilesMsg::ConfirmNo));
    let _ = app.update(Message::Files(id, FilesMsg::UploadPicked(vec!["/tmp/new.txt".into()])));
    assert!(files(&app).confirm.is_none());

    // A folder goes up too; one with the same name as a folder there merges into it, so it asks.
    let local = tempfile::tempdir().unwrap();
    let (logs, fresh) = (local.path().join("logs"), local.path().join("fresh"));
    std::fs::create_dir(&logs).unwrap();
    std::fs::create_dir(&fresh).unwrap();
    let _ = app.update(Message::Files(id, FilesMsg::UploadPicked(vec![logs.clone()])));
    assert_eq!(files(&app).confirm, Some(FileConfirm::Overwrite(vec![logs])));
    let _ = app.update(Message::Files(id, FilesMsg::ConfirmNo));
    app.notice = None;
    let _ = app.update(Message::Files(id, FilesMsg::UploadPicked(vec![fresh])));
    assert!(files(&app).confirm.is_none());
    assert!(app.notice.is_none(), "folders are not turned away");
}

#[test]
fn transfers_show_in_the_panel_and_the_status_bar() {
    use crate::files::{FilesMsg, TransferState};
    let (mut app, id) = app_with_files();
    {
        let f = &mut app.tabs[0].files;
        f.fake_transfer("backup.tar.gz", false, TransferState::Running);
        f.fake_transfer("app.conf", true, TransferState::Done);
        f.fake_transfer("big.iso", true, TransferState::Failed("권한이 없습니다".into()));
    }
    {
        let mut ui = simulator(ui::view(&app));
        for t in ["전송", "backup.tar.gz", "0%", "완료", "실패", "권한이 없습니다", "파일 전송 중 1"] {
            ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
        }
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("file-transfers"));
        }
    }
    // The indicator is there on the other sidebar pages too.
    let _ = app.update(Message::SidebarTab(crate::app::SidebarTab::Servers));
    simulator(ui::view(&app)).find("파일 전송 중 1").expect("status bar");
    // Clearing keeps what is still running.
    let _ = app.update(Message::Files(id, FilesMsg::TransfersClear));
    assert_eq!(app.tabs[0].files.transfers.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["backup.tar.gz"]);
    // Losing the connection stops transfers and forgets the listing, not the preference.
    app.tabs[0].files.follow = true;
    app.tabs[0].files.reset();
    let f = &app.tabs[0].files;
    assert!(f.follow && f.transfers.is_empty() && f.entries.is_empty() && f.link == crate::files::Link::Idle);
}

#[test]
fn new_server_dialog_copy() {
    let mut app = app();
    let _ = app.update(Message::HostNewIn(None));
    {
        let mut ui = simulator(ui::view(&app));
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("new-server"));
        }
        // Connection fields are always in view; extras sit behind tabs.
        for t in ["새 서버", "주소", "비밀번호", "SSH 키", "경유 서버", "터널", "저장"] {
            ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
        }
        for gone in ["고급 설정", "자동 터널", "jumphost 서버", "ProxyJump", "IdentityFile", "새 호스트", "ssh 명령으로 채우기", "저장하고 연결"] {
            assert!(ui.find(gone).is_err(), "{gone} should not appear");
        }
    }
    let _ = app.update(Message::HostTab(crate::app::HostTab::Tunnels));
    let mut ui = simulator(ui::view(&app));
    ui.find("주소").expect("connection fields stay while switching tabs");
    for t in ["자동 터널", "서버 포트 열기", "내 PC 포트 공유", "SOCKS 프록시", "MySQL", "터널 추가"] {
        ui.find(t).unwrap_or_else(|_| panic!("tunnel builder: {t} missing"));
    }
    assert!(ui.find("예: L:3306:localhost:3306").is_err());
}

#[test]
fn version_is_shown_only_in_about() {
    let v = env!("CARGO_PKG_VERSION");
    assert_eq!(crate::VERSION, v);
    let mut app = app();
    assert!(simulator(ui::view(&app)).find(format!("v{v}")).is_err(), "not in the main window");
    app.settings.sidebar_open = false;
    assert!(simulator(ui::view(&app)).find(format!("v{v}")).is_err(), "not in the status bar either");
    let _ = app.update(Message::About);
    assert!(app.about);
    let mut ui = simulator(ui::view(&app));
    ui.find(format!("버전 {v}")).expect("about dialog");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("about"));
    }
    ui.click("닫기").expect("close");
}

#[test]
fn opening_about_checks_for_updates_by_hand() {
    use crate::app::AboutCheck;
    let mut app = app();
    app.settings.update_check = false; // a manual check ignores the automatic-check setting
    let _ = app.update(Message::About);
    assert_eq!(app.about_check, Some(AboutCheck::Checking));
    simulator(ui::view(&app)).find("업데이트 확인 중…").expect("checking");
    let _ = app.update(Message::UpdateChecked(Ok(None)));
    assert_eq!(app.about_check, Some(AboutCheck::Done));
    simulator(ui::view(&app)).find("최신 버전입니다").expect("up to date");
    let _ = app.update(Message::UpdateChecked(Err("offline".into())));
    simulator(ui::view(&app)).find("업데이트를 확인하지 못했습니다: offline").expect("error shown");
    let rel = crate::update::Release { version: "9.9.9".into(), page: String::new(), dmg: None, sha256: None, sha256_url: None };
    let _ = app.update(Message::UpdateChecked(Ok(Some(rel))));
    let mut ui = simulator(ui::view(&app));
    ui.click("9.9.9 버전으로 업데이트").expect("update offered");
    for m in ui.into_messages() {
        let _ = app.update(m);
    }
    assert!(app.update_confirm);
    let _ = app.update(Message::About);
    assert_eq!((app.about, app.about_check), (false, None), "closing forgets the check");
}

fn saved(secrets: &MemSecrets) -> Vec<(String, String)> {
    let mut v: Vec<_> = secrets.0.lock().unwrap().iter().map(|(k, p)| (k.clone(), p.clone())).collect();
    v.sort();
    v
}

#[test]
fn editor_password_lives_in_keychain_only_and_follows_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hosts.toml");
    let secrets = Arc::new(MemSecrets::default());
    let mut app = app_with_secrets("", HostStore::default(), Some(path.clone()), ai_with("ollama", &[]), secrets.clone());

    let _ = app.update(Message::HostNewIn(None));
    let _ = app.update(Message::HostField(HostField::HostName, "203.0.113.7".into()));
    let _ = app.update(Message::HostField(HostField::User, "deploy".into()));
    let _ = app.update(Message::HostField(HostField::Port, "2222".into()));
    let _ = app.update(Message::HostField(HostField::Password, "s3cret-pw".into()));
    {
        let ui = simulator(ui::view(&app));
        drop(ui); // secure input renders without the value
    }
    let _ = app.update(Message::HostSave(false));
    assert!(app.editor.is_none());
    assert_eq!(saved(&secrets), [("deploy@203.0.113.7:2222".to_string(), "s3cret-pw".to_string())]);
    assert!(!std::fs::read_to_string(&path).unwrap().contains("s3cret"), "never written to hosts.toml");

    // Reopen: shown as saved, never echoed back.
    let alias = app.host_store.hosts[0].alias.clone();
    let _ = app.update(Message::HostEdit(alias.clone()));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.saved_password.as_deref(), Some("deploy@203.0.113.7:2222"));
    assert!(ed.password.is_empty());
    let mut ui = simulator(ui::view(&app));
    ui.find("저장된 비밀번호 삭제").expect("delete button");
    assert!(ui.find("s3cret-pw").is_err());
    drop(ui);

    // Port change moves the password to the new address.
    let _ = app.update(Message::HostField(HostField::Port, "2200".into()));
    let _ = app.update(Message::HostSave(false));
    assert_eq!(saved(&secrets), [("deploy@203.0.113.7:2200".to_string(), "s3cret-pw".to_string())]);

    // Forget.
    let _ = app.update(Message::HostEdit(alias.clone()));
    let _ = app.update(Message::HostForgetPassword);
    let _ = app.update(Message::HostSave(false));
    assert!(saved(&secrets).is_empty());

    // Deleting a server drops its password.
    let _ = app.update(Message::HostEdit(alias.clone()));
    let _ = app.update(Message::HostField(HostField::Password, "again".into()));
    let _ = app.update(Message::HostSave(false));
    assert_eq!(saved(&secrets).len(), 1);
    let _ = app.update(Message::HostEdit(alias));
    let _ = app.update(Message::HostDelete);
    assert!(saved(&secrets).is_empty());
}

#[test]
fn shared_password_survives_deleting_one_alias() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemSecrets::default());
    let mut app =
        app_with_secrets("", HostStore::default(), Some(dir.path().join("hosts.toml")), ai_with("ollama", &[]), secrets.clone());
    add_server(&mut app, None, "a", "root@198.51.100.4", None);
    add_server(&mut app, None, "b", "root@198.51.100.4", None);
    secrets.set("root@198.51.100.4:22", "pw").unwrap();
    let alias = app.host_store.hosts[0].alias.clone();
    let _ = app.update(Message::HostEdit(alias));
    let _ = app.update(Message::HostDelete);
    assert_eq!(saved(&secrets).len(), 1, "the other server still uses it");
}

fn password_prompt(app: &mut CoShell, id: crate::app::TabId, password: bool) -> futures::channel::oneshot::Receiver<crate::conn::Answers> {
    let (tx, rx) = futures::channel::oneshot::channel();
    let query = coshell_ssh::InteractiveQuery {
        hop: 0,
        label: "u@web".into(),
        name: String::new(),
        instructions: String::new(),
        prompts: vec![coshell_ssh::InteractivePrompt { text: "비밀번호".into(), echo: false }],
        password,
    };
    let _ = app.update(Message::Conn(id, crate::conn::ConnEvent::Interactive(query, crate::conn::Once::new(tx))));
    rx
}

#[test]
fn prompt_offers_save_and_saves_only_after_success() {
    let secrets = Arc::new(MemSecrets::default());
    let mut app = app_with_secrets("", HostStore::default(), None, ai_with("ollama", &[]), secrets.clone());
    let id = app.open_fake_ssh("web", &["u@web"], &[]);

    // OTP-style prompt: no save option.
    let _rx = password_prompt(&mut app, id, false);
    let mut ui = simulator(ui::view(&app));
    assert!(ui.find("이 서버 비밀번호 저장 (접속에 성공하면 키체인에 저장)").is_err());
    drop(ui);

    let mut rx = password_prompt(&mut app, id, true);
    let mut ui = simulator(ui::view(&app));
    ui.find("이 서버 비밀번호 저장 (접속에 성공하면 키체인에 저장)").expect("save checkbox");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("password-prompt"));
    }
    drop(ui);
    let _ = app.update(Message::PromptInput(id, 0, "typed-pw".into()));
    let _ = app.update(Message::PromptSave(id, true));
    let _ = app.update(Message::PromptSubmit(id));
    let answers = rx.try_recv().unwrap().unwrap().unwrap();
    assert_eq!(answers[0].as_str(), "typed-pw");

    let tab = app.tabs.iter().find(|t| t.id == id).unwrap();
    assert_eq!(tab.save_passwords.len(), 1);
    assert_eq!(tab.save_passwords[0].0, "u@web:22");
    assert!(saved(&secrets).is_empty(), "not before the connection succeeds");

    // Failed connection: nothing is stored.
    let _ = app.update(Message::Conn(id, crate::conn::ConnEvent::Done(crate::conn::Once::new(Err("auth failed".into())))));
    assert!(saved(&secrets).is_empty());
    assert!(app.tabs.iter().find(|t| t.id == id).unwrap().save_passwords.is_empty());
    assert!(app.tabs[0].prompt.is_none());
}

#[test]
fn saved_passwords_fill_only_auto_hops() {
    use coshell_ssh::{Auth, HostSpec};
    let secrets = MemSecrets::default();
    secrets.set("ops@10.0.0.1:22", "jump-pw").unwrap();
    secrets.set("app@10.0.0.2:2222", "target-pw").unwrap();
    let auto = || Auth::Auto { identity: None, password: None, passphrase: None };
    let mut chain = vec![
        HostSpec { host: "10.0.0.1".into(), port: 22, user: "ops".into(), auth: auto() },
        HostSpec { host: "10.0.0.2".into(), port: 2222, user: "app".into(), auth: Auth::Agent },
        HostSpec { host: "10.0.0.3".into(), port: 22, user: "app".into(), auth: auto() },
    ];
    crate::conn::fill_saved_passwords(&mut chain, &secrets);
    let pw = |h: &HostSpec| match &h.auth {
        Auth::Auto { password, .. } => password.as_ref().map(|p| p.as_str().to_string()),
        _ => None,
    };
    assert_eq!(pw(&chain[0]).as_deref(), Some("jump-pw"));
    assert!(matches!(chain[1].auth, Auth::Agent), "explicit auth is left alone");
    assert_eq!(pw(&chain[2]), None);
    assert!(!format!("{:?}", chain[0]).contains("jump-pw"), "Debug never prints the password");
}

/// Feed bytes straight into a tab's emulator (no shell round trip).
fn feed(app: &CoShell, id: crate::app::TabId, bytes: &[u8]) {
    use coshell_term::alacritty_terminal::vte::ansi::Processor;
    let tab = app.tabs.iter().find(|t| t.id == id).unwrap();
    let Phase::Live(s) = &tab.phase else { panic!("live tab") };
    let mut parser: Processor = Processor::new();
    parser.advance(&mut *s.term().lock(), bytes);
}

fn selection(app: &CoShell, id: crate::app::TabId) -> Option<String> {
    match &app.tabs.iter().find(|t| t.id == id).unwrap().phase {
        Phase::Live(s) => s.selection_text(),
        _ => None,
    }
}

#[test]
fn search_bar_finds_literal_text_and_reports_misses() {
    use crate::app::Shortcut;
    let mut app = app();
    let id = app.open_local();
    // No prompt here, and the wait for one is over: the raw terminal.
    past_startup(&mut app, id);
    feed(&app, id, b"\r\nerror: a.b failed (code 3)\r\n");
    let _ = app.update(Message::Shortcut(Shortcut::Find));
    assert!(app.search.is_some());
    // The bar owns the keyboard while it is open.
    assert!(!app.terminal_active(app.active_tab().unwrap()));
    simulator(ui::view(&app)).find("터미널 출력 검색").expect("search input");

    // Regex metacharacters are taken literally.
    let _ = app.update(Message::SearchQuery("a.b failed (code".into()));
    assert_eq!(app.search.as_ref().unwrap().found, Some(true));
    assert_eq!(selection(&app, id).as_deref(), Some("a.b failed (code"));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let mut ui = simulator(ui::view(&app));
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("search"));
    }

    let _ = app.update(Message::SearchQuery("no-such-text-zz".into()));
    assert_eq!(app.search.as_ref().unwrap().found, Some(false));
    simulator(ui::view(&app)).find("결과 없음").expect("miss is shown");

    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert!(app.search.is_none());
    assert!(app.terminal_active(app.active_tab().unwrap()));
}

#[test]
fn zoom_shortcuts_change_clamp_and_persist_font_size() {
    use crate::app::Shortcut;
    use crate::settings::{FONT_SIZE_DEFAULT, FONT_SIZE_MIN, Settings};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let mut app = app();
    app.settings_path = Some(path.clone());
    let _ = app.update(Message::Shortcut(Shortcut::Zoom(1)));
    assert_eq!(app.settings.font_size, FONT_SIZE_DEFAULT + 1.0);
    let _ = app.update(Message::PersistState);
    assert_eq!(Settings::load(&path).unwrap().font_size, FONT_SIZE_DEFAULT + 1.0);
    for _ in 0..100 {
        let _ = app.update(Message::Shortcut(Shortcut::Zoom(-1)));
    }
    assert_eq!(app.settings.font_size, FONT_SIZE_MIN);
    let _ = app.update(Message::Shortcut(Shortcut::Zoom(0)));
    assert_eq!(app.settings.font_size, FONT_SIZE_DEFAULT);
}

#[test]
fn settings_dialog_validates_applies_and_saves() {
    use crate::app::{SettingsTab, Shortcut};
    use crate::settings::{CursorKind, Scheme, Settings};
    use coshell_term::alacritty_terminal::vte::ansi::CursorShape;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let mut app = app();
    app.settings_path = Some(path.clone());
    let id = app.open_local();

    let _ = app.update(Message::Shortcut(Shortcut::Settings));
    assert!(app.settings_draft.is_some());
    assert!(!app.terminal_active(app.active_tab().unwrap()));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("화면 언어").expect("dialog opens on the general page");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("settings"));
        }
    }
    let _ = app.update(Message::SettingsTab(SettingsTab::Shortcuts));
    simulator(ui::view(&app)).find("터미널 출력 검색").expect("shortcut reference");
    let _ = app.update(Message::SettingsTab(SettingsTab::Terminal));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("글씨 모양").expect("terminal page, text tab");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("settings-terminal"));
        }
    }
    // The steppers move numbers within their limits.
    let _ = app.update(Message::SettingsScrollbackStep(1));
    assert_eq!(app.settings_draft.as_ref().unwrap().scrollback, "11000");
    let _ = app.update(Message::SettingsAttachLines("15".into()));
    let _ = app.update(Message::SettingsAttachLinesStep(-1));
    assert_eq!(app.settings_draft.as_ref().unwrap().attach_lines, "10", "not below the minimum");
    let _ = app.update(Message::SettingsScheme(Scheme::Light));
    let _ = app.update(Message::SettingsCursor(CursorKind::Beam));
    let _ = app.update(Message::SettingsOptionMeta(false));
    let _ = app.update(Message::SettingsFontSize(2));

    // Bad numbers keep the dialog open, on the tab where the number is, and change nothing.
    let _ = app.update(Message::SettingsTab(SettingsTab::General));
    let _ = app.update(Message::SettingsScrollback("lots".into()));
    let _ = app.update(Message::SettingsSave);
    assert!(app.settings_draft.as_ref().is_some_and(|d| d.error.is_some()));
    assert_eq!(app.settings_draft.as_ref().map(|d| (d.tab, d.term_tab)), Some((SettingsTab::Terminal, crate::app::TermTab::Scrolling)));
    assert_eq!(app.settings, Settings::default());
    assert!(!path.exists());

    let _ = app.update(Message::SettingsScrollback("500".into()));
    let _ = app.update(Message::SettingsAttachLines("120".into()));
    let _ = app.update(Message::SettingsSave);
    assert!(app.settings_draft.is_none());
    let want = Settings {
        scheme: Scheme::Light,
        cursor: CursorKind::Beam,
        option_as_meta: false,
        font_size: 15.0,
        scrollback: 500,
        ai_attach_lines: 120,
        ..Settings::default()
    };
    assert_eq!(app.settings, want);
    assert_eq!(Settings::load(&path).unwrap(), want);
    // Open sessions pick the change up at once.
    let Phase::Live(s) = &app.tabs.iter().find(|t| t.id == id).unwrap().phase else { panic!("live") };
    assert_eq!(s.term().lock().renderable_content().cursor.shape, CursorShape::Beam);
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        feed(&app, id, b"\r\n\x1b[32mok\x1b[0m light scheme \x1b[31merror\x1b[0m\r\n");
        let mut ui = simulator(ui::view(&app));
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("light-scheme"));
    }

    // Cancel discards edits.
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::SettingsScheme(Scheme::Dark));
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert_eq!(app.settings.scheme, Scheme::Light);
}

#[test]
fn window_size_is_remembered() {
    use crate::settings::Settings;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let mut app = app();
    app.settings_path = Some(path.clone());
    let _ = app.update(Message::WindowResized(iced::Size::new(900.0, 620.0)));
    assert!(!path.exists(), "written after a delay, not on every event");
    let _ = app.update(Message::PersistState);
    let saved = Settings::load(&path).unwrap();
    assert_eq!((saved.window.width, saved.window.height), (900.0, 620.0));
}

#[test]
fn exited_session_offers_restart() {
    let mut app = app();
    let id = app.open_local();
    simulator(ui::view(&app)).find("셸이 종료되었습니다").expect_err("no banner while running");
    let _ = app.update(Message::Term(id, coshell_term::TermEvent::Exited));
    let mut ui = simulator(ui::view(&app));
    ui.find("셸이 종료되었습니다").expect("banner");
    ui.click("새 셸 시작").expect("restart button");
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.iter().any(|m| matches!(m, Message::Retry(t) if *t == id)), "{messages:?}");

    let _ = app.update(Message::Retry(id));
    let tab = app.tabs.iter().find(|t| t.id == id).unwrap();
    assert!(!tab.exited && matches!(tab.phase, Phase::Live(_)));

    // A dropped SSH session is worded as a connection.
    app.mark_remote(id);
    let _ = app.update(Message::Term(id, coshell_term::TermEvent::Exited));
    simulator(ui::view(&app)).find("다시 연결").expect("reconnect button");
}

#[test]
fn closing_a_connected_ssh_tab_asks_first() {
    use crate::app::Shortcut;
    let mut app = app();
    let local = app.open_local();
    let _ = app.update(Message::Close(local));
    assert!(app.tabs.is_empty(), "local shells close at once");

    let id = app.open_local();
    app.mark_remote(id);
    let _ = app.update(Message::Shortcut(Shortcut::CloseTab));
    assert_eq!((app.tabs.len(), app.close_confirm), (1, Some(id)));
    simulator(ui::view(&app)).find("연결 닫기").expect("confirm dialog");
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert_eq!((app.tabs.len(), app.close_confirm), (1, None));

    let _ = app.update(Message::Close(id));
    let _ = app.update(Message::CloseConfirmed(id));
    assert!(app.tabs.is_empty() && app.close_confirm.is_none());
}

#[test]
fn server_delete_needs_a_second_press() {
    let mut store = HostStore::default();
    store.upsert(None, HostDef { alias: "web".into(), hostname: Some("10.0.0.1".into()), ..HostDef::default() });
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    let _ = app.update(Message::HostEdit("web".into()));
    let mut ui = simulator(ui::view(&app));
    ui.find("정말 삭제").expect_err("not armed yet");
    ui.click("서버 삭제").expect("delete button");
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.iter().any(|m| matches!(m, Message::HostDeleteAsk)), "{messages:?}");
    assert!(app.host_store.get("web").is_some());

    let _ = app.update(Message::HostDeleteAsk);
    simulator(ui::view(&app)).find("정말 삭제").expect("armed");
    let _ = app.update(Message::HostDelete);
    assert!(app.host_store.get("web").is_none());
}

#[test]
fn host_right_click_menu_edits_and_deletes() {
    use iced::mouse::{Button, Event as M};
    let mut store = HostStore::default();
    store.upsert(None, HostDef { alias: "web".into(), name: Some("웹 서버".into()), hostname: Some("10.0.0.1".into()), ..HostDef::default() });
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    // With a session in front the side panel lists the servers (the server page lists them itself).
    app.open_local();

    // Right click on the row opens its menu; a left click would connect instead.
    let mut ui = simulator(ui::view(&app));
    let row = ui.find("10.0.0.1").expect("host row").visible_bounds().expect("visible");
    ui.point_at(row.center());
    let _ = ui.simulate([mouse(M::ButtonPressed(Button::Right)), mouse(M::ButtonReleased(Button::Right))]);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.iter().any(|m| matches!(m, Message::HostMenu(Some(a)) if a == "web")), "{messages:?}");
    assert!(!messages.iter().any(|m| matches!(m, Message::HostConnect(_))), "{messages:?}");
    let _ = app.update(Message::HostMenu(Some("web".into())));

    // Edit opens the editor and closes the menu.
    let mut ui = simulator(ui::view(&app));
    ui.click("편집").expect("edit item");
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(matches!(messages.as_slice(), [Message::HostEdit(a)] if a == "web"), "{messages:?}");
    let _ = app.update(Message::HostEdit("web".into()));
    assert!(app.editor.is_some() && app.host_menu.is_none());
    let _ = app.update(Message::HostEditorClose);

    // A click elsewhere only dismisses it.
    let _ = app.update(Message::HostMenu(Some("web".into())));
    let mut ui = simulator(ui::view(&app));
    ui.point_at((TERM_LEFT + 50.0, IN_TERMINAL_Y));
    let _ = ui.simulate([mouse(M::ButtonPressed(Button::Left)), mouse(M::ButtonReleased(Button::Left))]);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(matches!(messages.as_slice(), [Message::HostMenu(None)]), "{messages:?}");

    // Delete asks first; cancelling keeps the server.
    let _ = app.update(Message::HostMenu(Some("web".into())));
    let mut ui = simulator(ui::view(&app));
    ui.click("삭제").expect("delete item");
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(matches!(messages.as_slice(), [Message::HostMenuDelete(a)] if a == "web"), "{messages:?}");
    let _ = app.update(Message::HostMenuDelete("web".into()));
    assert!(app.host_menu.is_none() && app.delete_confirm.as_deref() == Some("web"));
    simulator(ui::view(&app)).find("웹 서버 서버를 삭제할까요?").expect("confirm dialog");
    // The question owns the keyboard: Enter must not land in the shell behind it.
    assert!(!app.terminal_active(app.active_tab().unwrap()));
    let _ = app.update(Message::HostDeleteCancel);
    assert!(app.terminal_active(app.active_tab().unwrap()));
    assert!(app.host_store.get("web").is_some());

    let _ = app.update(Message::HostMenuDelete("web".into()));
    let _ = app.update(Message::HostDeleteConfirmed("web".into()));
    assert!(app.host_store.get("web").is_none() && app.delete_confirm.is_none());
}

#[test]
fn escape_closes_the_dialog_in_front_first() {
    use crate::app::Shortcut;
    let mut app = app_with("", HostStore::default(), None, ai_with("ollama", &[]));
    app.open_local();
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::About);
    assert_eq!(app.overlay(), Some(crate::app::Overlay::About));
    assert!(!app.terminal_active(app.active_tab().unwrap()));

    // About is drawn over the settings: it goes first, the settings stay.
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert!(!app.about && app.settings_draft.is_some());
    assert_eq!(app.overlay(), Some(crate::app::Overlay::Settings));
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert_eq!(app.overlay(), None);
    assert!(app.terminal_active(app.active_tab().unwrap()));
}

#[test]
fn ssh_config_hosts_cannot_be_deleted_from_the_menu() {
    let mut app = app_with("Host bastion\n  HostName 10.0.0.9\n", HostStore::default(), None, ai_with("ollama", &[]));
    app.open_local();
    let _ = app.update(Message::HostMenu(Some("bastion".into())));
    let mut ui = simulator(ui::view(&app));
    ui.click("삭제").expect("delete item");
    // The pointer may pass over the server's card under the menu on its way: that is not a press.
    let pressed: Vec<Message> = ui.into_messages().filter(|m| !matches!(m, Message::HostHover(..))).collect();
    assert!(pressed.is_empty(), "disabled: {pressed:?}");
    let _ = app.update(Message::HostMenuDelete("bastion".into()));
    assert!(app.delete_confirm.is_none());
}

fn mouse(e: iced::mouse::Event) -> iced::Event {
    iced::Event::Mouse(e)
}

/// A point inside the terminal grid on every platform's chrome layout.
const IN_TERMINAL_Y: f32 = 200.0;
/// Left edge of the terminal: right of the side panel and its divider.
const TERM_LEFT: f32 = crate::settings::SIDEBAR_W_DEFAULT + 4.0;

#[test]
fn dragging_selects_text_and_typing_clears_it() {
    use iced::mouse::{Button, Event as M};
    let mut app = app();
    let id = app.open_local();
    // No prompt here, and the wait for one is over: the raw terminal.
    past_startup(&mut app, id);
    feed(&app, id, "hello world\r\n".repeat(20).as_bytes());
    {
        let mut ui = simulator(ui::view(&app));
        ui.point_at((TERM_LEFT + 5.0, IN_TERMINAL_Y));
        let _ = ui.simulate([mouse(M::ButtonPressed(Button::Left))]);
        ui.point_at((TERM_LEFT + 340.0, IN_TERMINAL_Y));
        let _ = ui.simulate([
            mouse(M::CursorMoved { position: (TERM_LEFT + 340.0, IN_TERMINAL_Y).into() }),
            mouse(M::ButtonReleased(Button::Left)),
        ]);
    }
    assert_eq!(selection(&app, id).as_deref(), Some("hello world"));
    {
        // A plain click (no drag) leaves nothing selected.
        let mut ui = simulator(ui::view(&app));
        ui.point_at((TERM_LEFT + 50.0, IN_TERMINAL_Y));
        let _ = ui.simulate([mouse(M::ButtonPressed(Button::Left)), mouse(M::ButtonReleased(Button::Left))]);
    }
    assert_eq!(selection(&app, id), None);
}

#[test]
fn mouse_aware_programs_get_clicks_and_wheel() {
    use iced::mouse::{Button, Event as M, ScrollDelta};
    let mut app = app();
    let id = app.open_local();
    // No prompt here, and the wait for one is over: the raw terminal.
    past_startup(&mut app, id);
    // DECSET 1000 (report clicks) + 1006 (SGR encoding), as vim/tmux/htop do.
    feed(&app, id, b"\x1b[?1000h\x1b[?1006h");
    let mut ui = simulator(ui::view(&app));
    ui.point_at((TERM_LEFT + 50.0, IN_TERMINAL_Y));
    let _ = ui.simulate([
        mouse(M::ButtonPressed(Button::Left)),
        mouse(M::ButtonReleased(Button::Left)),
        mouse(M::WheelScrolled { delta: ScrollDelta::Lines { x: 0.0, y: -1.0 } }),
    ]);
    let sent: Vec<String> = ui
        .into_messages()
        .filter_map(|m| match m {
            Message::Input(t, bytes) if t == id => Some(String::from_utf8_lossy(&bytes).into_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(sent[0].starts_with("\x1b[<0;") && sent[0].ends_with('M'), "{sent:?}");
    assert!(sent[1].starts_with("\x1b[<0;") && sent[1].ends_with('m'), "{sent:?}");
    assert!(sent[2].starts_with("\x1b[<65;") && sent[2].ends_with('M'), "{sent:?}");
    // The click went to the program, not into a local selection.
    assert_eq!(selection(&app, id), None);
}

#[test]
fn tabs_rename_step_and_reorder() {
    use crate::app::Shortcut;
    let mut app = app();
    let a = app.open_local();
    let b = app.open_local();
    let order = |app: &CoShell| app.tabs.iter().map(|t| t.id).collect::<Vec<_>>();

    let _ = app.update(Message::Shortcut(Shortcut::TabStep(1)));
    assert_eq!(app.active, Some(a), "wraps around");
    let _ = app.update(Message::Shortcut(Shortcut::TabMove(1)));
    assert_eq!(order(&app), [b, a]);
    let _ = app.update(Message::Shortcut(Shortcut::TabMove(1)));
    assert_eq!(order(&app), [b, a], "already last");

    // Second click on the active tab starts a rename.
    let _ = app.update(Message::Activate(a));
    assert!(app.rename.is_none());
    let _ = app.update(Message::Activate(a));
    assert!(app.rename.as_ref().is_some_and(|(id, _)| *id == a));
    assert!(!app.terminal_active(app.active_tab().unwrap()));
    let _ = app.update(Message::TabRename("  배포 로그\u{7}  ".into()));
    let _ = app.update(Message::Activate(a));
    assert!(app.rename.is_some(), "clicking inside the field keeps editing");
    let _ = app.update(Message::TabRenameCommit);
    assert_eq!(app.active_tab().unwrap().display_name(), "배포 로그");
    simulator(ui::view(&app)).find("배포 로그").expect("tab shows the new name");

    // Escape cancels; an empty name restores the automatic one.
    app.rename = Some((a, "x".into()));
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert_eq!(app.active_tab().unwrap().display_name(), "배포 로그");
    app.rename = Some((a, "  ".into()));
    let _ = app.update(Message::TabRenameCommit);
    assert!(app.active_tab().unwrap().custom_name.is_none());
}

#[test]
fn notices_are_toasts_and_unsafe_links_are_refused() {
    let mut app = app();
    assert!(app.notice.is_none());
    for bad in ["file:///etc/passwd", "javascript:alert(1)", "https://a.test/ --flag", "https://a.test/\u{1b}[0m"] {
        app.notice = None;
        let _ = app.update(Message::OpenLink(bad.into()));
        assert_eq!(app.notice.as_deref(), Some("열 수 없는 링크입니다"), "{bad}");
    }
    let mut ui = simulator(ui::view(&app));
    ui.find("열 수 없는 링크입니다").expect("toast");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("toast"));
    }
    drop(ui);
    let _ = app.update(Message::NoticeDismiss);
    assert!(app.notice.is_none());
}

#[test]
fn chat_greets_with_the_server_name_not_the_terminal_title() {
    let mut app = app();
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    tab.name = "console".into();
    tab.title = "ubuntu@console: ~".into();
    let _ = app.update(Message::AskToggle);
    simulator(ui::view(&app)).find("console에 대해서 물어보세요").expect("server name");
    // A name the user typed for the tab wins.
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().custom_name = Some("운영 콘솔".into());
    simulator(ui::view(&app)).find("운영 콘솔에 대해서 물어보세요").expect("custom name");
}

#[test]
fn sidebar_width_follows_its_divider_within_limits() {
    use crate::settings::{SIDEBAR_W_MAX, SIDEBAR_W_MIN};
    let mut app = app();
    let _ = app.update(Message::WindowResized(iced::Size::new(1400.0, 800.0)));
    let _ = app.update(Message::DividerDragStart);
    let _ = app.update(Message::DividerDragTo(300.0));
    assert_eq!(app.settings.sidebar_width, 300.0);
    let _ = app.update(Message::DividerDragTo(10.0));
    assert_eq!(app.settings.sidebar_width, SIDEBAR_W_MIN);
    let _ = app.update(Message::DividerDragTo(900.0));
    assert_eq!(app.settings.sidebar_width, SIDEBAR_W_MAX);
    let _ = app.update(Message::DividerDragEnd);
    // Moving the mouse after release changes nothing.
    let _ = app.update(Message::DividerDragTo(250.0));
    assert_eq!(app.settings.sidebar_width, SIDEBAR_W_MAX);
}

#[test]
fn sidebar_lists_servers_and_commands_type_into_the_terminal() {
    let mut store = HostStore::default();
    store.upsert(None, HostDef { alias: "web".into(), name: Some("web-01".into()), hostname: Some("10.0.0.1".into()), group: Some("서비스".into()), env: Env::Prod, ..HostDef::default() });
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    let id = app.open_local();
    let mut ui = simulator(ui::view(&app));
    ui.find("운영").expect("environment group header");
    // A stray click on the row does not connect; the plug that shows on hover does.
    ui.click("web-01").expect("server row");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(!msgs.iter().any(|m| matches!(m, Message::HostConnect(_))), "{msgs:?}");
    let mut ui = simulator(ui::view(&app));
    ui.find(iced::widget::Id::new(crate::ui_sidebar::HOST_ACTION)).expect_err("no icon until hovered");
    drop(ui);
    let _ = app.update(Message::HostHover("web".into(), true));
    let mut ui = simulator(ui::view(&app));
    ui.click(iced::widget::Id::new(crate::ui_sidebar::HOST_ACTION)).expect("connect icon");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::HostConnect(a) if a == "web")), "{msgs:?}");
    // Leaving another row does not clear this one's hover.
    let _ = app.update(Message::HostHover("other".into(), false));
    assert_eq!(app.host_hover.as_deref(), Some("web"));
    let _ = app.update(Message::HostHover("web".into(), false));
    assert!(app.host_hover.is_none());

    // Folding a group hides its servers.
    let _ = app.update(Message::GroupToggle("운영".into()));
    assert!(simulator(ui::view(&app)).find("web-01").is_err());

    // An AI-suggested command's pencil types it without Enter.
    let _ = app.update(Message::TermInsert("uptime".into()));
    assert!(app.notice.is_none(), "typed into the live terminal: {:?}", app.notice);
    assert!(app.tabs.iter().any(|t| t.id == id));
}

#[test]
fn production_lock_controls_the_second_click_for_changes() {
    let mut app = app();
    let id = app.open_local();
    simulator(ui::view(&app)).find("운영 안전 잠금 켜짐").expect_err("no lock outside production");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().env = Env::Prod;
    let cmd = "sudo systemctl restart nginx".to_string();
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().chat.turns.push(turn(Role::Assistant, "m"));
    let _ = app.update(Message::AiRun(id, 0, cmd.clone()));
    assert_eq!(app.tabs.iter().find(|t| t.id == id).unwrap().chat.run_confirm.as_deref(), Some(cmd.as_str()), "lock on: asks first");
    let _ = app.update(Message::AiRunCancel(id));
    assert!(app.tabs.iter().find(|t| t.id == id).unwrap().chat.run_confirm.is_none());

    simulator(ui::view(&app)).find("운영 안전 잠금 켜짐").expect("lock shows on a production tab");
    let _ = app.update(Message::ProdGuard);
    assert!(!app.prod_guard);
    let _ = app.update(Message::AiRun(id, 0, cmd.clone()));
    assert!(app.tabs.iter().find(|t| t.id == id).unwrap().chat.run_confirm.is_none(), "lock off: runs at once");
    // Destructive commands still ask, lock or not.
    let _ = app.update(Message::AiRun(id, 0, "rm -rf /tmp/x".into()));
    assert_eq!(app.tabs.iter().find(|t| t.id == id).unwrap().chat.run_confirm.as_deref(), Some("rm -rf /tmp/x"));
}

#[test]
fn tab_key_moves_focus_only_inside_forms() {
    let mut app = app();
    app.open_local();
    assert!(!app.form_open(), "in the terminal, Tab goes to the shell");
    let _ = app.update(Message::SettingsOpen);
    assert!(app.form_open());
    let _ = app.update(Message::SettingsClose);
    let _ = app.update(Message::PalettePick(crate::app::PaletteItem::NewHost));
    assert!(app.form_open());
    let _ = app.update(Message::HostEditorClose);
    assert!(!app.form_open());
}

#[test]
fn menu_paste_reaches_the_terminal_only_when_it_has_the_keyboard() {
    use crate::terminal::paste_bytes;
    assert_eq!(paste_bytes("a\r\nb\n", false), b"a\rb\r");
    assert_eq!(paste_bytes("x\x1b[201~y", true), b"\x1b[200~xy\x1b[201~");
    assert_eq!(paste_bytes("x\x1b[20\x1b[201~1~y", true), b"\x1b[200~xy\x1b[201~", "a marker wrapped round another");
    assert_eq!(paste_bytes("echo hi\x03\rtouch x\r", true), b"\x1b[200~echo hi\rtouch x\r\x1b[201~", "Ctrl+C would end the paste");
    assert_eq!(paste_bytes("a\tb\x04\x1a\x1b[A\u{9b}c", false), b"a\tb[Ac", "no other key either");

    let mut app = app();
    let id = app.open_local();
    feed(&app, id, b"copy me\r\n");
    let _ = app.update(Message::Shortcut(crate::app::Shortcut::Find));
    let _ = app.update(Message::SearchQuery("copy me".into()));
    let _ = app.update(Message::SearchClose);
    assert_eq!(selection(&app, id).as_deref(), Some("copy me"), "what the Copy menu item copies");

    // Pasting while a dialog is open must not type into the shell (it would also clear the selection there).
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::TermPasted(Some("rm -rf /\n".into())));
    assert!(!app.terminal_active(app.active_tab().unwrap()));
}

#[test]
fn settings_dialog_holds_servers_and_ai_pages() {
    use crate::app::{SettingsTab, Shortcut};
    let mut app = app();
    app.open_local();

    // The AI panel's settings button opens the AI page of the one dialog.
    let _ = app.update(Message::AiSettingsOpen);
    assert_eq!(app.settings_draft.as_ref().map(|d| d.tab), Some(SettingsTab::Ai));
    assert!(app.ai.settings.is_some());
    let _ = app.update(Message::AiSettingsName("Renamed".into()));

    // Servers page lists hosts; editing one opens the editor above the dialog, and Esc closes the editor first.
    let _ = app.update(Message::SettingsTab(SettingsTab::Servers));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("bastion").expect("server listed");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("settings-servers"));
        }
    }
    let _ = app.update(Message::HostEdit("bastion".into()));
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert!(app.editor.is_none());
    assert!(app.settings_draft.is_some());

    // One Save stores the AI draft too.
    let _ = app.update(Message::SettingsSave);
    assert!(app.settings_draft.is_none() && app.ai.settings.is_none());
    assert_eq!(app.ai.active().name, "Renamed");

    // Cancel drops an AI draft.
    let _ = app.update(Message::AiSettingsOpen);
    let _ = app.update(Message::AiSettingsName("Dropped".into()));
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert!(app.ai.settings.is_none());
    assert_eq!(app.ai.active().name, "Renamed");
}

#[test]
fn chat_opens_and_closes_with_its_shortcut_and_tabs_stay_compact() {
    let mut app = app();
    app.open_local();
    let id = app.open_local();
    assert!(app.ask.is_none(), "closed until asked for");
    let mut ui = simulator(ui::view(&app));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("ai-closed"));
    }
    assert!(ui.find("터미널 출력은 직접 첨부할 때만 전송됩니다").is_err(), "chat hidden");
    drop(ui);
    // ⌘L: the conversation rises over the terminal, with its tools; again, and it is gone.
    let _ = app.update(Message::AskToggle);
    assert_eq!(app.ask, Some((id, "#".to_string())));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("터미널 출력은 직접 첨부할 때만 전송됩니다").expect("chat shown");
    }
    let _ = app.update(Message::AskToggle);
    assert!(app.ask.is_none());
    assert!(simulator(ui::view(&app)).find("터미널 출력은 직접 첨부할 때만 전송됩니다").is_err());
}

/// Throwaway keys generated for these tests only.
const TEST_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACCupRzXAGYmowrqEFkAqjdtyvtD0QxKHmqOXVtSzFTGiQAAAIgfyi2uH8ot
rgAAAAtzc2gtZWQyNTUxOQAAACCupRzXAGYmowrqEFkAqjdtyvtD0QxKHmqOXVtSzFTGiQ
AAAEBanwDBbhObOrD2XHhiR/WzwthNSeXIqywbhUIIrD7yb66lHNcAZiajCuoQWQCqN23K
+0PRDEoeao5dW1LMVMaJAAAABHRlc3QB
-----END OPENSSH PRIVATE KEY-----
";
/// Passphrase `pw`.
const TEST_KEY_ENCRYPTED: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABBVctzBIt
AnwQEs/5bNwgZ1AAAAGAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIHEK6QZ//+nnRihM
7IJZ23aStYHnQ36HAvW7IeF5EaRAAAAAkNN+ucdNAcm3q4Sao1GJUCG/Ifr2QCorNxgLw1
7wx8sVRniKc+tgQITrG6Z6ERr/ANgTGV3ZpCLuKsUg8U85T4vxfzdbhqEYaxAny/YCod7n
J50yCVMeApycgdYG6T+PEQHaQvFzU3YpIFOGAaWLcSp6aSlSEP+0V/uwsoxtwi4Iia4FRo
5e/uW6mCMpqV44Ow==
-----END OPENSSH PRIVATE KEY-----
";

#[test]
fn ssh_keys_are_listed_imported_picked_and_deleted() {
    use crate::app::SettingsTab;
    let home = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".ssh")).unwrap();
    std::fs::write(home.path().join(".ssh/id_ed25519"), TEST_KEY).unwrap();
    std::fs::write(home.path().join(".ssh/config"), "Host x\n").unwrap();
    std::fs::write(home.path().join(".ssh/known_hosts"), "").unwrap();
    let secrets = Arc::new(MemSecrets::default());
    let mut app = CoShell::with_parts(
        home.path().into(),
        String::new(),
        HostStore::default(),
        Some(cfg.path().join("hosts.toml")),
        ai_with("ollama", &[]),
        "me".into(),
        None,
        secrets.clone(),
    );

    // ~/.ssh keys show up; config / known_hosts do not.
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::SettingsTab(SettingsTab::Keys));
    let names: Vec<_> = app.keys.iter().map(|k| (k.name.as_str(), k.info.algorithm.as_str(), k.managed)).collect();
    assert_eq!(names, [("id_ed25519", "ED25519", false)]);

    // Import from a file: name taken from the file, saved owner-only with its public half.
    let _ = app.update(Message::KeyImportOpen);
    let _ = app.update(Message::KeyImportLoaded(Some(("work.pem".into(), TEST_KEY.into()))));
    let _ = app.update(Message::KeyImportNote("배포용".into()));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("ED25519 키").expect("key recognised");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("key-import"));
        }
    }
    let _ = app.update(Message::KeyImportSave);
    assert!(app.key_import.is_none(), "{:?}", app.key_import.as_ref().and_then(|k| k.error.clone()));
    let saved_key = cfg.path().join("keys/work.pem");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&saved_key).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(std::fs::read_to_string(cfg.path().join("keys/work.pem.pub")).unwrap().starts_with("ssh-ed25519 "));
    let work = app.keys.iter().find(|k| k.name == "work.pem").expect("listed");
    assert!(work.managed);
    assert_eq!(work.note.as_deref(), Some("배포용"));

    // Encrypted key: a wrong passphrase is refused; the right one goes to the keychain only.
    let _ = app.update(Message::KeyImportOpen);
    let _ = app.update(Message::KeyImportName("locked".into()));
    let _ = app.update(Message::KeyImportLoaded(Some(("e".into(), TEST_KEY_ENCRYPTED.into()))));
    let _ = app.update(Message::KeyImportPassphrase("wrong".into()));
    let _ = app.update(Message::KeyImportSave);
    assert!(app.key_import.as_ref().is_some_and(|k| k.error.is_some()));
    let _ = app.update(Message::KeyImportPassphrase("pw".into()));
    let _ = app.update(Message::KeyImportSave);
    assert!(app.key_import.is_none());
    let locked = cfg.path().join("keys/locked");
    assert_eq!(saved(&secrets), [(format!("key:{}", locked.display()), "pw".to_string())]);
    {
        let mut ui = simulator(ui::view(&app));
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("keys-page"));
        }
        ui.find("locked").expect("card");
    }

    // Picked in the server editor, stored as a ~ path.
    let _ = app.update(Message::HostNewIn(None));
    let _ = app.update(Message::HostField(HostField::Identity, "~/.ssh/id_ed25519".into()));
    let chosen = app.editor.as_ref().unwrap().def.identity_file.clone();
    assert_eq!(chosen.as_deref(), Some("~/.ssh/id_ed25519"));
    assert_eq!(crate::ui_keys::chosen_key_label(&app, chosen.as_deref()), "id_ed25519 · ED25519");
    assert_eq!(crate::ui_keys::chosen_key_label(&app, None), "자동 (ssh-agent · 기본 키)");
    assert_eq!(crate::ui_keys::chosen_key_label(&app, Some("/elsewhere/k")), "직접 지정: /elsewhere/k");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let mut ui = simulator(ui::view(&app));
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("key-picker"));
    }
    let _ = app.update(Message::HostEditorClose);

    // Deleting needs a second click and removes the file, side files and passphrase.
    let _ = app.update(Message::KeyDeleteAsk(locked.clone()));
    assert!(locked.exists());
    let _ = app.update(Message::KeyDelete(locked.clone()));
    assert!(!locked.exists() && !cfg.path().join("keys/locked.pub").exists());
    assert!(saved(&secrets).is_empty());
    // ~/.ssh keys are never deleted from the app.
    let _ = app.update(Message::KeyDelete(home.path().join(".ssh/id_ed25519")));
    assert!(home.path().join(".ssh/id_ed25519").exists());
}

#[test]
fn saved_key_passphrase_is_handed_to_the_connection() {
    use coshell_ssh::{Auth, HostSpec};
    let secrets = MemSecrets::default();
    secrets.set("key:/k/work", "pw").unwrap();
    let mut chain = vec![HostSpec {
        host: "h".into(),
        port: 22,
        user: "u".into(),
        auth: Auth::Auto { identity: Some("/k/work".into()), password: None, passphrase: None },
    }];
    crate::conn::fill_saved_passwords(&mut chain, &secrets);
    assert!(matches!(&chain[0].auth, Auth::Auto { passphrase: Some(p), .. } if p.as_str() == "pw"));
}

/// A tab whose terminal has no shell behind it: only what a test feeds shows up,
/// and whatever the app types goes nowhere (no timing races with a real shell).
fn quiet_tab(app: &mut CoShell) -> crate::app::TabId {
    use coshell_term::{GridSize, Session, Transport};
    struct Sink;
    impl Transport for Sink {
        fn write(&self, _: &[u8]) {}
        fn resize(&self, _: GridSize) {}
    }
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    tab.phase = Phase::Live(Session::new(Arc::new(Sink), Box::new(std::io::Cursor::new(Vec::new())), GridSize::DEFAULT));
    id
}

/// Simulate a finished reply in tab `id` (the terminal sits at an idle prompt).
fn reply(app: &mut CoShell, id: crate::app::TabId, question: &str, answer: &str) {
    feed(app, id, b"\x1b[2J\x1b[3J\x1b[Hme@host:~ $ ");
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    tab.chat.turns.push(turn(Role::User, question));
    tab.chat.turns.push(Turn { text: String::new(), ..turn(Role::Assistant, "") });
    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Delta(answer.to_string()))));
    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Done { stop_reason: Some("end_turn".into()) })));
}

fn chat_of(app: &CoShell, id: crate::app::TabId) -> &Chat {
    &app.tabs.iter().find(|t| t.id == id).unwrap().chat
}

fn ran(lines: &str, _exit: u32) -> Message {
    Message::AgentDone(0, Ok(crate::app::ScreenRun { text: lines.trim_end().to_string(), finished: true }))
}

#[test]
fn agent_runs_a_read_only_command_reads_it_and_carries_on() {
    use crate::ai::ExecState;
    let mut app = app();
    let id = quiet_tab(&mut app);
    assert!(!app.settings.ai_auto, "manual by default");
    app.settings.ai_auto = true;

    reply(&mut app, id, "목록 보여줘", "홈 폴더부터 볼게요.\n```bash\nls -al\n```\n");
    let chat = chat_of(&app, id);
    let exec = chat.turns.last().unwrap().execs.last().expect("command started");
    assert_eq!((exec.cmd.as_str(), &exec.state), ("ls -al", &ExecState::Running));
    assert!(chat.is_working(), "busy while it runs: send is blocked, stop cancels");

    // Result comes back: shown on the command, fed to the model as a hidden turn, next answer streams.
    let Message::AgentDone(_, r) = ran("devora-ai\ndevora-gateway\napi_key=sk-live-0123456789abcdef\n", 0) else { unreachable!() };
    let _ = app.update(Message::AgentDone(id, r));
    let chat = chat_of(&app, id);
    let n = chat.turns.len();
    assert_eq!(n, 4, "user, assistant(command), hidden result, new assistant");
    let exec = &chat.turns[1].execs[0];
    assert!(exec.sent);
    let ExecState::Done { output, secrets } = &exec.state else { panic!("{:?}", exec.state) };
    assert_eq!(*secrets, 1);
    assert!(!output.contains("sk-live"), "secrets masked before anything leaves");
    let hidden = &chat.turns[2];
    assert!(hidden.hidden && hidden.role == Role::User);
    assert!(hidden.sent.starts_with("<command_result>\n$ ls -al\ndevora-ai"), "{}", hidden.sent);
    assert!(chat.is_working() && chat.turns[3].role == Role::Assistant);

    // The chat shows one compact line for the command, never the hidden turn; output opens on click.
    app.ask = Some((id, "#".into()));
    let mut ui = simulator(ui::view(&app));
    ui.find("실행 완료").expect("compact command line");
    assert!(ui.find("<command_result").is_err());
    drop(ui);
    let _ = app.update(Message::AgentToggle(id, 1, 0));
    let mut ui = simulator(ui::view(&app));
    ui.find("api_key=••••••••").expect("output shown");
    // The output can be selected and copied like terminal text: a triple click takes a line.
    use iced::keyboard::{self, Key, Modifiers, key};
    use iced::{Event, Point, mouse};
    let line = ui.find("devora-gateway").expect("output line").bounds();
    ui.point_at(Point::new(line.x + 4.0, line.center_y()));
    let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
    let copy = Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Character("c".into()),
        modified_key: Key::Character("c".into()),
        physical_key: key::Physical::Code(key::Code::KeyC),
        location: keyboard::Location::Standard,
        modifiers: if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL | Modifiers::SHIFT },
        text: None,
        repeat: false,
    });
    ui.simulate([press.clone(), release.clone(), press.clone(), release.clone(), press.clone(), release.clone(), copy.clone()]);
    let copied: Vec<String> = ui.into_messages().filter_map(|m| if let Message::AiCopy(t) = m { Some(t) } else { None }).collect();
    assert_eq!(copied, vec!["devora-gateway".to_string()]);
    let _ = app.update(Message::AgentToggle(id, 1, 0));

    // The model answers from the result, in Markdown; no command, so nothing more runs.
    let summary = "홈 디렉터리 `/home/hwr` 목록이에요.\n\n**폴더**\n\n| 이름 | 수정일 |\n|---|---|\n| devora-ai/ | 11월 12일 |\n| devora-gateway/ | 11월 4일 |\n\n- 설정 파일에 키가 하나 보여서 가렸어요.\n\n안쪽 폴더도 볼까요?";
    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Delta(summary.into()))));
    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Done { stop_reason: None })));
    assert!(chat_of(&app, id).turns.last().unwrap().execs.is_empty());
    // The reply's prose can be selected and copied too (a tall window, so the sheet does not scroll).
    let _ = app.update(Message::WindowResized(iced::Size::new(1024.0, 1600.0)));
    let settings = iced::Settings { default_font: crate::fonts::SANS, ..Default::default() };
    let mut ui = iced_test::Simulator::with_size(settings, (1024.0, 1600.0), ui::view(&app));
    let line = ui.find("안쪽 폴더도 볼까요?").expect("reply text").bounds();
    ui.point_at(Point::new(line.x + 4.0, line.center_y()));
    ui.simulate([press.clone(), release.clone(), press.clone(), release.clone(), press, release, copy]);
    let copied: Vec<String> = ui.into_messages().filter_map(|m| if let Message::AiCopy(t) = m { Some(t) } else { None }).collect();
    assert_eq!(copied, vec!["안쪽 폴더도 볼까요?".to_string()]);
    let _ = app.update(Message::WindowResized(iced::Size::new(1024.0, 768.0)));
    let mut ui = simulator(ui::view(&app));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("ai-agent"));
    }
}

#[test]
fn agent_holds_back_on_risk_production_and_long_chains() {
    let mut app = app();
    app.settings.ai_auto = true;
    let id = quiet_tab(&mut app);
    let started = |app: &CoShell| !chat_of(app, id).turns.last().unwrap().execs.is_empty();

    // Destructive commands are never run for the user; a placeholder can not run.
    for answer in ["```bash\nrm -rf /nonexistent-coshell\n```", "```bash\nsudo kill -9 912\n```", "```bash\npodman logs <name>\n```", "그냥 설명만 할게요."] {
        let _ = app.update(Message::AiNewChat(id));
        reply(&mut app, id, "q", answer);
        assert!(!started(&app), "{answer}");
    }
    // A change is run in auto.
    let _ = app.update(Message::AiNewChat(id));
    reply(&mut app, id, "q", "```bash\nsudo systemctl restart nginx\n```");
    assert!(started(&app), "auto runs changes");
    let _ = app.update(Message::AiStop(id));
    feed(&app, id, b"\r\nme@host:~ $ ");

    // Production (locked): looks by itself and the result goes on without a click; changes wait for ▶.
    let _ = app.update(Message::AiNewChat(id));
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().env = Env::Prod;
    reply(&mut app, id, "상태", "```bash\nuptime\n```");
    let Message::AgentDone(_, r) = ran("up 8 days\n", 0) else { unreachable!() };
    let _ = app.update(Message::AgentDone(id, r));
    assert_eq!(chat_of(&app, id).turns.len(), 4, "sent at once");
    assert!(simulator(ui::view(&app)).find("AI에 보내기").is_err(), "no click asked for");
    let _ = app.update(Message::AiStop(id));
    let _ = app.update(Message::AiNewChat(id));
    reply(&mut app, id, "q", "```bash\nsudo systemctl restart nginx\n```");
    assert!(!started(&app), "a change on a locked production server waits for ▶");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().env = Env::None;

    // No step limit: it keeps going as long as the model asks for commands.
    let _ = app.update(Message::AiNewChat(id));
    reply(&mut app, id, "q", "```bash\nuptime\n```");
    for _ in 0..30 {
        assert!(started(&app), "still going");
        let Message::AgentDone(_, r) = ran("x\n", 0) else { unreachable!() };
        let _ = app.update(Message::AgentDone(id, r));
        feed(&app, id, b"\r\nme@host:~ $ ");
        let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Delta("```bash\nuptime\n```".into()))));
        let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Done { stop_reason: None })));
    }
    assert_eq!(chat_of(&app, id).agent_steps(), 30);
    assert!(started(&app));
    let _ = app.update(Message::AiStop(id));
    feed(&app, id, b"\r\nme@host:~ $ ");

    // Manual: the assistant only suggests.
    let _ = app.update(Message::AiMode(id, crate::assist::Agent::Manual));
    let _ = app.update(Message::AiNewChat(id));
    reply(&mut app, id, "q", "```bash\nuptime\n```");
    assert!(!started(&app));
}

#[test]
fn agent_reads_the_command_off_the_terminal_it_typed_into() {
    use coshell_term::{GridSize, Session, Transport};
    struct Sink;
    impl Transport for Sink {
        fn write(&self, _: &[u8]) {}
        fn resize(&self, _: GridSize) {}
    }
    // What the user's terminal shows once the command has run.
    let screen = b"Last login: today\r\nhwr@pi:~ $ ls -al\r\ndevora-ai\r\ndevora-gateway\r\nhwr@pi:~ $ ";
    let s = Session::new(std::sync::Arc::new(Sink), Box::new(std::io::Cursor::new(&screen[..])), GridSize::DEFAULT);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let run = rt.block_on(crate::app::watch_screen(s.term().clone(), "hwr@pi:~ $".into(), "ls -al".into(), std::time::Duration::from_secs(20))).unwrap();
    assert_eq!(run, crate::app::ScreenRun { text: "devora-ai\ndevora-gateway".into(), finished: true });
}

#[test]
fn ai_is_told_where_commands_run() {
    let mut app = app();
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    assert_eq!(crate::ui_ai::target_label(tab), "local shell on this computer");
    // The title (usually user@host: dir) comes from the shell: kept plain and short.
    tab.title = "hwr@raspberrypi: ~/apps\x07\"x".into();
    assert_eq!(crate::ui_ai::target_label(tab), "local shell on this computer, terminal title \"hwr@raspberrypi: ~/appsx\"");
    tab.title = "y".repeat(500);
    assert!(crate::ui_ai::target_label(tab).len() < 150);
}

#[test]
fn ai_profiles_take_custom_paths_auth_headers_and_parameters() {
    use crate::app::{AdvField, SettingsTab};
    use coshell_ai::{AuthStyle, Header};
    use iced::widget::text_editor::{Action, Edit};
    let mut app = app_with("", HostStore::default(), None, ai_with("claude", &[]));
    let _ = app.update(Message::AiSettingsOpen);
    let _ = app.update(Message::AiSettingsSelect(0)); // Claude (Anthropic)
    let _ = app.update(Message::AiSettingsAdvanced);

    let _ = app.update(Message::AiSettingsAdv(AdvField::ChatPath, "/anthropic/v1/messages".into()));
    let _ = app.update(Message::AiSettingsAuth(AuthStyle::Bearer));
    let _ = app.update(Message::AiSettingsAdv(AdvField::MaxTokens, "8192".into()));
    let _ = app.update(Message::AiSettingsAdv(AdvField::Temperature, "0.2".into()));
    let type_into = |app: &mut CoShell, text: &str, on: fn(Action) -> Message| {
        for c in text.chars() {
            let _ = app.update(on(Action::Edit(if c == '\n' { Edit::Enter } else { Edit::Insert(c) })));
        }
    };
    // A bad header line blocks saving and says why.
    type_into(&mut app, "X-Team ops", Message::AiSettingsHeaders);
    assert!(app.ai.settings.as_ref().unwrap().adv.error.is_some());
    let _ = app.update(Message::SettingsSave);
    let d = app.settings_draft.as_ref().expect("still open");
    assert_eq!(d.tab, SettingsTab::Ai);
    assert!(d.error.as_deref().is_some_and(|e| e.contains("헤더")), "{:?}", d.error);

    let _ = app.update(Message::AiSettingsHeaders(Action::SelectAll));
    type_into(&mut app, "X-Team: ops", Message::AiSettingsHeaders);
    assert_eq!(app.settings_draft.as_ref().unwrap().error, None, "fixed input clears the old save error");
    type_into(&mut app, r#"{"thinking": {"type": "enabled", "budget_tokens": 2000}}"#, Message::AiSettingsExtra);
    assert_eq!(app.ai.settings.as_ref().unwrap().adv.error, None);
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let mut ui = simulator(ui::view(&app));
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("ai-advanced"));
    }
    let _ = app.update(Message::SettingsSave);
    assert!(app.settings_draft.is_none(), "saved");

    let a = &app.ai.store.profiles[0].advanced;
    assert_eq!(a.chat_path, "/anthropic/v1/messages");
    assert_eq!(a.auth, AuthStyle::Bearer);
    assert_eq!(a.headers, [Header { name: "X-Team".into(), value: "ops".into() }]);
    assert_eq!((a.max_tokens, a.temperature), (Some(8192), Some(0.2)));
    assert!(a.extra_body.contains("budget_tokens"));
    assert_eq!(coshell_ai::chat_url(&app.ai.store.profiles[0]), "https://api.anthropic.com/anthropic/v1/messages");

    // Reopened: the typed fields come back as they were saved.
    let _ = app.update(Message::AiSettingsOpen);
    let adv = &app.ai.settings.as_ref().unwrap().adv;
    assert_eq!((adv.max_tokens.as_str(), adv.temperature.as_str(), adv.headers.text().trim()), ("8192", "0.2", "X-Team: ops"));
}

/// Product screenshots for the README (demo data only).
/// `COSHELL_README_DIR=docs/images cargo test -p coshell-app readme_screenshots -- --ignored`
/// In English with `COSHELL_README_LANG=en`; the language is process-wide, so it runs by itself.
#[test]
#[ignore = "writes README images"]
fn readme_screenshots() {
    use crate::ai::{Exec, ExecState};
    use crate::app::SettingsTab;
    let Ok(dir) = std::env::var("COSHELL_README_DIR") else { return };
    let dir = Path::new(&dir).to_path_buf();
    let en = std::env::var("COSHELL_README_LANG").is_ok_and(|l| l == "en");
    if en {
        crate::i18n::set(crate::i18n::Lang::En);
    }
    let l = |ko: &'static str, english: &'static str| if en { english } else { ko };
    let shot = |app: &CoShell, name: &str| {
        let mut ui = simulator(ui::view(app));
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(dir.join(name));
        // The same screen in the light appearance, for looking at (COSHELL_LIGHT=1). The appearance
        // is process-wide: this test runs by itself, and puts it back.
        if std::env::var_os("COSHELL_LIGHT").is_some() {
            crate::theme::set_light(true);
            let mut ui = simulator(ui::view(app));
            let _ = ui.snapshot(&iced::Theme::Light).unwrap().matches_image(dir.join(format!("{name}-light")));
            crate::theme::set_light(false);
        }
    };
    let def = |alias: &str, name: &str, group: &str, env: Env, host: &str, user: &str, jump: Option<&str>| HostDef {
        alias: alias.into(),
        name: Some(name.into()),
        group: Some(group.into()),
        env,
        hostname: Some(host.into()),
        user: Some(user.into()),
        proxy_jump: jump.map(String::from),
        ..HostDef::default()
    };
    let mut store = HostStore::default();
    for d in [
        def("web-01", l("웹 서버 1", "Web server 1"), l("서비스", "Services"), Env::Prod, "10.0.1.21", "deploy", Some("bastion")),
        def("web-02", l("웹 서버 2", "Web server 2"), l("서비스", "Services"), Env::Prod, "10.0.1.22", "deploy", Some("bastion")),
        def("db-01", l("주 DB", "Main DB"), l("서비스", "Services"), Env::Prod, "10.0.2.10", "dba", Some("bastion")),
        def("stage", l("스테이징", "Staging"), l("서비스", "Services"), Env::Stage, "10.0.9.5", "deploy", Some("bastion")),
        def("pi", l("라즈베리파이", "Raspberry Pi"), l("홈랩", "Homelab"), Env::Dev, "192.0.2.36", "pi", None),
        def("nas", "NAS", l("홈랩", "Homelab"), Env::None, "192.0.2.40", "admin", None),
    ] {
        store.upsert(None, d);
    }
    let cfg = "Host bastion\n HostName 203.0.113.10\n User ec2-user\n";

    // 1. Hero: a production session where the assistant checks for itself and explains.
    let mut app = app_with(cfg, store.clone(), None, ai_with("claude", &[("claude", "k")]));
    let _ = quiet_tab(&mut app);
    let id = app.open_fake_ssh("web-01", &["ec2-user@bastion", "deploy@web-01"], &[38, 41]);
    {
        use coshell_term::{GridSize, Session, Transport};
        struct Sink;
        impl Transport for Sink {
            fn write(&self, _: &[u8]) {}
            fn resize(&self, _: GridSize) {}
        }
        let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
        tab.phase = Phase::Live(Session::new(Arc::new(Sink), Box::new(std::io::Cursor::new(Vec::new())), GridSize::DEFAULT));
        tab.env = Env::Prod;
        tab.title = "deploy@web-01: ~".into();
        tab.route = vec!["ec2-user@bastion".into(), "deploy@web-01".into()];
        tab.stats = Some(crate::metrics::Stats { cpu: 31, mem: 60, disk: 71, disk_mount: "/var".into(), os: Some("Ubuntu 22.04 LTS".into()), latency_ms: Some(79) });
    }
    feed(
        &app,
        id,
        concat!(
            "\x1b[2J\x1b[H\x1b[1;32mdeploy@web-01\x1b[0m:\x1b[1;34m~\x1b[0m$ sudo systemctl status nginx --no-pager | head -4\r\n",
            "\x1b[31m×\x1b[0m nginx.service - A high performance web server and a reverse proxy server\r\n",
            "     Loaded: loaded (/lib/systemd/system/nginx.service; enabled; preset: enabled)\r\n",
            "     Active: \x1b[1;31mfailed\x1b[0m (Result: exit-code) since Fri 2026-11-13 09:12:44 KST; 3min ago\r\n",
            "    Process: 4182 ExecStart=/usr/sbin/nginx -g daemon on; (code=exited, status=1/FAILURE)\r\n",
            "\x1b[1;32mdeploy@web-01\x1b[0m:\x1b[1;34m~\x1b[0m$ sudo ss -tlnp | grep :80\r\n",
            "LISTEN 0      511          0.0.0.0:80        0.0.0.0:*    users:((\"apache2\",pid=912,fd=4))\r\n",
            "\x1b[1;32mdeploy@web-01\x1b[0m:\x1b[1;34m~\x1b[0m$ "
        )
        .as_bytes(),
    );
    {
        let t = turn;
        let chat = &mut app.tabs.iter_mut().find(|t| t.id == id).unwrap().chat;
        chat.turns.push(t(Role::User, l("nginx가 왜 안 떠?", "Why won't nginx start?")));
        chat.turns.push(Turn {
            execs: vec![Exec {
                cmd: "sudo ss -tlnp | grep :80".into(),
                state: ExecState::Done {
                    output: "LISTEN 0 511 0.0.0.0:80 0.0.0.0:* users:((\"apache2\",pid=912,fd=4))".into(),
                    secrets: 0,
                },
                sent: true,
                open: false,
                manual: false,
                seq: None,
            }],
            ..t(Role::Assistant, l("80번 포트를 누가 쓰고 있는지부터 볼게요.\n```bash\nsudo ss -tlnp | grep :80\n```", "Let me see what is using port 80 first.\n```bash\nsudo ss -tlnp | grep :80\n```"))
        });
        chat.turns.push(Turn { hidden: true, ..t(Role::User, "") });
        chat.turns.push(t(
            Role::Assistant,
            l(
                "**apache2**가 80번 포트를 잡고 있어서 nginx가 시작을 못 하고 있어요.\n\n| 포트 | 프로세스 | PID |\n|---|---|---|\n| 80 | apache2 | 912 |\n\napache2를 멈추고 nginx를 다시 올리면 됩니다. 운영 서버라 실행은 직접 눌러 주세요.\n```bash\nsudo systemctl stop apache2 && sudo systemctl restart nginx\n```",
                "**apache2** is holding port 80, so nginx can't start.\n\n| Port | Process | PID |\n|---|---|---|\n| 80 | apache2 | 912 |\n\nStop apache2 and start nginx again. This is a production server, so press Run yourself.\n```bash\nsudo systemctl stop apache2 && sudo systemctl restart nginx\n```",
            ),
        ));
    }
    // The conversation shows on the chat sheet (⌘L).
    let _ = app.update(Message::AskToggle);
    shot(&app, "hero");

    // 2. Server board: groups, environments, jump hosts.
    let mut app = app_with(cfg, store.clone(), None, ai_with("claude", &[]));
    shot(&app, "servers");

    // 3. Server editor: block-built auto tunnel.
    let _ = app.update(Message::HostEdit("db-01".into()));
    let _ = app.update(Message::HostTab(crate::app::HostTab::Tunnels));
    let _ = app.update(Message::TunnelPreset(3306));
    shot(&app, "server-editor");

    // 4. SSH keys.
    let home = tempfile::tempdir().unwrap();
    let conf = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".ssh")).unwrap();
    std::fs::write(home.path().join(".ssh/id_ed25519"), TEST_KEY).unwrap();
    let mut app = CoShell::with_parts(
        home.path().into(),
        cfg.into(),
        store.clone(),
        Some(conf.path().join("hosts.toml")),
        ai_with("claude", &[]),
        "me".into(),
        None,
        Arc::new(MemSecrets::default()),
    );
    for (name, key, note) in [("work-deploy", TEST_KEY, l("운영 배포용", "Production deploys")), ("homelab", TEST_KEY_ENCRYPTED, "")] {
        let _ = app.update(Message::SettingsOpen);
        let _ = app.update(Message::KeyImportOpen);
        let _ = app.update(Message::KeyImportName(name.into()));
        let _ = app.update(Message::KeyImportLoaded(Some((name.into(), key.into()))));
        let _ = app.update(Message::KeyImportNote(note.into()));
        if key == TEST_KEY_ENCRYPTED {
            let _ = app.update(Message::KeyImportPassphrase("pw".into()));
        }
        let _ = app.update(Message::KeyImportSave);
    }
    let _ = app.update(Message::SettingsTab(SettingsTab::Keys));
    shot(&app, "ssh-keys");

    // 5. AI providers: Anthropic / OpenAI compatible, advanced options.
    let _ = app.update(Message::SettingsTab(SettingsTab::Ai));
    let _ = app.update(Message::AiSettingsSelect(1));
    let _ = app.update(Message::AiSettingsAdvanced);
    let _ = app.update(Message::AiSettingsAdv(crate::app::AdvField::MaxTokens, "8192".into()));
    let _ = app.update(Message::AiSettingsAdv(crate::app::AdvField::Temperature, "0.2".into()));
    shot(&app, "ai-settings");
}

#[test]
fn korean_being_composed_is_drawn_inline() {
    let mut app = app();
    let _ = quiet_tab(&mut app);
    let _ = app.update(Message::AskToggle);
    fn compose(app: &CoShell) -> iced_test::Simulator<'_, Message> {
        use iced::advanced::input_method;
        let mut ui = simulator(ui::view(app));
        ui.click(iced::widget::Id::new(crate::app::ASK_INPUT)).expect("chat field");
        let _ = ui.simulate([
            iced::Event::InputMethod(input_method::Event::Opened),
            iced::Event::InputMethod(input_method::Event::Preedit("한글입ㄹ".into(), None)),
            iced::Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now())),
        ]);
        ui
    }
    // The app hears that composing started…
    let msgs: Vec<Message> = compose(&app).into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::Composing(true))), "{msgs:?}");
    for m in msgs {
        let _ = app.update(m);
    }
    assert!(app.composing);
    // …so the editor's placeholder steps aside and the syllable shows inline, no box or underline.
    let mut ui = compose(&app);
    assert!(ui.find("이 세션에 대해 질문하거나 명령을 요청하세요").is_err());
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("ime-preedit"));
    }
}

#[test]
fn run_button_waits_for_the_reply_and_turns_into_progress_once_pressed() {
    use crate::ai::ExecState;
    use crate::ui_ai::RUN_BTN;
    let mut app = app();
    let id = quiet_tab(&mut app);
    // The conversation shows on the chat sheet (⌘L).
    let _ = app.update(Message::AskToggle);
    assert!(!app.settings.ai_auto, "manual: nothing runs by itself");
    let cmd = "sudo systemctl restart nginx";
    let answer = format!("재시작할게요.\n```bash\n{cmd}\n```");
    let has_run_button = |app: &CoShell| simulator(ui::view(app)).find(iced::widget::Id::new(RUN_BTN)).is_ok();

    // While the reply is still streaming there is no ▶ to press.
    {
        let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
        tab.chat.turns.push(turn(Role::User, "nginx 재시작"));
        tab.chat.turns.push(turn(Role::Assistant, &answer));
        let (_task, handle) = iced::Task::<Message>::none().abortable();
        tab.chat.working = Some(handle);
    }
    assert!(!has_run_button(&app), "no ▶ before the reply is complete");
    let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Done { stop_reason: None })));
    assert!(chat_of(&app, id).turns[1].execs.is_empty(), "manual: not run by the assistant");
    assert!(has_run_button(&app));

    // Pressed: typed into the terminal, and the card becomes a progress line without ▶.
    feed(&app, id, b"\x1b[2J\x1b[3J\x1b[Hme@host:~ $ ");
    let _ = app.update(Message::AiRun(id, 1, cmd.into()));
    let e = &chat_of(&app, id).turns[1].execs[0];
    assert_eq!((e.cmd.as_str(), &e.state, e.manual), (cmd, &ExecState::Running, true));
    assert!(!has_run_button(&app), "no second ▶ while it runs");
    let _ = app.update(Message::AiRun(id, 1, cmd.into()));
    assert_eq!(chat_of(&app, id).turns[1].execs.len(), 1, "a second press while running does nothing");

    // Done: shown on the card, and the assistant hears the result and carries on (the ▶ press was the OK).
    let Message::AgentDone(_, r) = ran("Job for nginx.service done.\n", 0) else { unreachable!() };
    let _ = app.update(Message::AgentDone(id, r));
    let chat = chat_of(&app, id);
    assert!(matches!(chat.turns[1].execs[0].state, ExecState::Done { .. }));
    assert!(chat.turns[2].hidden && chat.turns[2].sent.contains("systemctl restart nginx"));
}

#[test]
fn new_release_is_offered_in_the_status_bar() {
    use crate::update::Release;
    let mut app = app();
    assert!(app.settings.update_check, "on by default");
    let rel = Release {
        version: "9.0.0".into(),
        page: "https://github.com/softkr/CoShell/releases/tag/v9.0.0".into(),
        dmg: Some("https://example.com/CoShell-9.0.0.dmg".into()),
        sha256: Some("0".repeat(64)),
        sha256_url: None,
    };
    let _ = app.update(Message::UpdateChecked(Ok(Some(rel.clone()))));
    assert!(app.notice.as_deref().is_some_and(|n| n.contains("9.0.0")));
    let mut ui = simulator(ui::view(&app));
    ui.click("9.0.0 업데이트").expect("status bar offer");
    for m in ui.into_messages() {
        let _ = app.update(m);
    }
    assert!(app.update_confirm);
    // `cargo test` is not an app bundle, so the dialog offers the release page instead.
    let mut ui = simulator(ui::view(&app));
    ui.find("릴리스 페이지 열기").expect("dialog");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("update"));
    }
    drop(ui);
    let _ = app.update(Message::Shortcut(crate::app::Shortcut::Escape));
    assert!(!app.update_confirm);

    // Checked again later: told only once per version; gone when up to date or failing quietly.
    app.notice = None;
    let _ = app.update(Message::UpdateChecked(Ok(Some(rel))));
    assert!(app.notice.is_none());
    let _ = app.update(Message::UpdateChecked(Err("offline".into())));
    assert!(app.update.is_some(), "a failed check keeps what was found");
    let _ = app.update(Message::UpdateChecked(Ok(None)));
    assert!(app.update.is_none());
    assert!(simulator(ui::view(&app)).find("9.0.0 업데이트").is_err());
}

#[test]
fn composing_syllable_is_kept_when_the_caret_moves_away() {
    use iced::advanced::input_method::Event as Ime;
    use iced::keyboard::key::Named;
    let mut app = app();
    let id = quiet_tab(&mut app);
    let draft = |app: &CoShell| app.ask.as_ref().map_or(String::new(), |(_, q)| q.trim_start_matches('#').to_string());
    // "한국" committed, "어" still composing, then something moves the caret.
    let typing = |last: iced::Event| {
        vec![
            iced::Event::InputMethod(Ime::Opened),
            iced::Event::InputMethod(Ime::Commit("한국".into())),
            iced::Event::InputMethod(Ime::Preedit("어".into(), None)),
            iced::Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now())),
            last,
        ]
    };
    for (what, last, os_also_commits) in [
        ("arrow key", iced_test::simulator::press_key(Named::ArrowLeft, None), true),
        ("click elsewhere", iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)), false),
    ] {
        app.ask = Some((id, "#".into()));
        let mut ui = simulator(ui::view(&app));
        ui.click(iced::widget::Id::new(crate::app::ASK_INPUT)).expect("chat field");
        let mut events = typing(last);
        if os_also_commits {
            // Some input methods commit the syllable themselves right after: it must not double.
            events.push(iced::Event::InputMethod(Ime::Commit("어".into())));
        }
        let _ = ui.simulate(events);
        let msgs: Vec<Message> = ui.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
        assert_eq!(draft(&app), "한국어", "{what}");
    }
}

/// Wraps a view and records, on every redraw, whether it asked for the input method.
struct ImeProbe<'a> {
    content: iced::Element<'a, Message>,
    seen: std::rc::Rc<std::cell::RefCell<Vec<bool>>>,
}

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for ImeProbe<'_> {
    fn size(&self) -> iced::Size<iced::Length> {
        self.content.as_widget().size()
    }
    fn children(&self) -> Vec<iced::advanced::widget::Tree> {
        vec![iced::advanced::widget::Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut iced::advanced::widget::Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn layout(&mut self, tree: &mut iced::advanced::widget::Tree, renderer: &iced::Renderer, limits: &iced::advanced::layout::Limits) -> iced::advanced::layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn draw(&self, tree: &iced::advanced::widget::Tree, renderer: &mut iced::Renderer, theme: &iced::Theme, style: &iced::advanced::renderer::Style, layout: iced::advanced::Layout<'_>, cursor: iced::mouse::Cursor, viewport: &iced::Rectangle) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn operate(&mut self, tree: &mut iced::advanced::widget::Tree, layout: iced::advanced::Layout<'_>, renderer: &iced::Renderer, operation: &mut dyn iced::advanced::widget::Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut iced::advanced::widget::Tree, event: &iced::Event, layout: iced::advanced::Layout<'_>, cursor: iced::mouse::Cursor, renderer: &iced::Renderer, clipboard: &mut dyn iced::advanced::Clipboard, shell: &mut iced::advanced::Shell<'_, Message>, viewport: &iced::Rectangle) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        if matches!(event, iced::Event::Window(iced::window::Event::RedrawRequested(_))) {
            self.seen.borrow_mut().push(matches!(shell.input_method_mut(), iced::advanced::InputMethod::Enabled { .. }));
        }
    }
}

#[test]
fn input_method_lets_go_of_a_syllable_the_app_committed() {
    use iced::advanced::input_method::Event as Ime;
    use iced::keyboard::key::Named;
    let mut app = app();
    let _id = quiet_tab(&mut app);
    let _ = app.update(Message::AskToggle);
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let probe = ImeProbe { content: ui::view(&app), seen: seen.clone() };
    let mut ui = simulator(iced::Element::new(probe));
    ui.click(iced::widget::Id::new(crate::app::ASK_INPUT)).expect("chat field");
    let redraw = || iced::Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()));
    // "솔" composing; the caret moves away, so the app commits it itself. macOS still holds it as
    // marked text and would type it again on the next key, into whatever field has the caret then:
    // one frame without the input method makes it drop it. The field gets it back right after.
    let _ = ui.simulate([
        iced::Event::InputMethod(Ime::Opened),
        iced::Event::InputMethod(Ime::Preedit("솔".into(), None)),
        redraw(),
        iced_test::simulator::press_key(Named::ArrowLeft, None),
        redraw(),
        redraw(),
    ]);
    assert_eq!(*seen.borrow(), [true, false, true]);
}

#[test]
fn enter_sends_the_composing_syllable_once() {
    use iced::advanced::input_method::Event as Ime;
    use iced::keyboard::key::Named;
    let mut app = app();
    let id = quiet_tab(&mut app);
    let _ = app.update(Message::AskToggle);
    let mut ui = simulator(ui::view(&app));
    ui.click(iced::widget::Id::new(crate::app::ASK_INPUT)).expect("chat field");
    // macOS on Enter while "응" is composing: it commits the syllable, then delivers the Enter, in one go.
    let _ = ui.simulate([
        iced::Event::InputMethod(Ime::Opened),
        iced::Event::InputMethod(Ime::Preedit("응".into(), None)),
        iced::Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now())),
        iced::Event::InputMethod(Ime::Preedit(String::new(), None)),
        iced::Event::InputMethod(Ime::Commit("응".into())),
        iced_test::simulator::press_key(Named::Enter, None),
    ]);
    let msgs: Vec<Message> = ui.into_messages().collect();
    for m in msgs {
        let _ = app.update(m);
    }
    let chat = &app.tabs.iter().find(|t| t.id == id).unwrap().chat;
    let sent: Vec<&str> = chat.turns.iter().filter(|t| t.role == Role::User).map(|t| t.text.as_str()).collect();
    assert_eq!(sent, ["응"]);
    assert!(chat.draft.text().trim().is_empty(), "{:?}", chat.draft.text());
}

/// The design's sample screen (coshell_ai_native_ssh_terminal.html) rebuilt with the real app:
/// production server app-01 with two command blocks, live figures and the disk conversation.
#[test]
fn design_sample_screen() {
    use crate::blocks::{Meta, Sig, Source};
    let mut store = HostStore::default();
    for (alias, ip, user, env) in [("app-01", "192.168.10.42", "ops", Env::Prod), ("db-01", "192.168.10.48", "dba", Env::Prod), ("dev-01", "10.0.4.15", "dev", Env::Dev)] {
        store.upsert(None, HostDef { alias: alias.into(), hostname: Some(ip.into()), user: Some(user.into()), env, ..HostDef::default() });
    }
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    let _ = app.update(Message::WindowResized(iced::Size::new(1440.0, 900.0)));
    let id = app.open_local();
    let dev = app.open_local();
    let _ = app.update(Message::Activate(id));
    // Let the real shell print its prompt, then replace the screen with the sample.
    std::thread::sleep(std::time::Duration::from_millis(800));
    for (tid, name, env, route) in [(id, "app-01", Env::Prod, "ops@192.168.10.42"), (dev, "dev-01", Env::Dev, "dev@10.0.4.15")] {
        app.mark_remote(tid);
        let t = app.tabs.iter_mut().find(|t| t.id == tid).unwrap();
        t.name = name.into();
        t.custom_name = Some(name.into());
        t.env = env;
        t.alias = Some(name.into());
        t.route = vec![route.into()];
    }
    feed(
        &app,
        id,
        b"\x1b[H\x1b[2J\x1b[3Jops@app-01:~$ df -h /var\r\nFilesystem      Size  Used Avail Use% Mounted on\r\n/dev/sda2        80G   73G  7.0G  91% /var\r\nops@app-01:~$ du -h -d 1 /var/log\r\n56G     /var/log/nginx\r\n12G     /var/log/app\r\n3.4G    /var/log/audit\r\n1.2G    /var/log/journal\r\n72G     /var/log\r\nops@app-01:~$ ",
    );
    {
        let t = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
        t.sig = Some(Sig::UserHost("ops@app-01".into()));
        let meta = |cmd: &str, source, time: &str, ms| Meta { time: time.into(), took: Some(std::time::Duration::from_millis(ms)), ..Meta::new(cmd, source) };
        t.metas = vec![meta("df -h /var", Source::User, "06:34:12", 18), meta("du -h -d 1 /var/log", Source::Ai, "06:34:19", 142)];
        t.stats = Some(crate::metrics::Stats { cpu: 34, mem: 62, disk: 91, disk_mount: "/var".into(), os: Some("Ubuntu 22.04 LTS".into()), latency_ms: Some(22) });
        t.chat.turns.push(turn(Role::User, "디스크 사용량이 높은 이유를 확인해줘."));
        t.chat.turns.push(Turn {
            execs: vec![Exec {
                cmd: "du -h -d 1 /var/log".into(),
                state: ExecState::Done { output: "56G /var/log/nginx\n12G /var/log/app".into(), secrets: 0 },
                sent: true,
                open: false,
                manual: false,
                seq: None,
            }],
            ..turn(
                Role::Assistant,
                "`/var` 사용량이 **91%**예요. 로그 디렉터리별 용량을 확인했어요. `/var/log/nginx`가 **56G**로 대부분을 차지하고 있습니다.\n\n```bash\ndu -h -d 1 /var/log\n```\n\n```bash\n# 가장 큰 Nginx 로그 파일 5개 확인\nls -lhS /var/log/nginx | head -n 5\n```",
            )
        });
    }
    load_fonts();
    let settings = iced::Settings { default_font: crate::fonts::SANS, ..Default::default() };
    let mut ui = iced_test::Simulator::with_size(settings, (1440.0, 900.0), ui::view(&app));
    // The cards say where a command ran with a folder chip. Which server it is and its latency
    // are on the tab and the server's row in the sidebar, so the status bar repeats neither.
    assert!(ui.find("지연시간").is_err());
    assert!(ui.find("ops@app-01 (192.168.10.42)").is_err());
    for t in ["df -h /var", "06:34:12", "SSH 연결됨", "22ms", "Ubuntu 22.04 LTS", "운영 안전 잠금 켜짐"] {
        ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
    }
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("design-sample"));
    }
}


#[test]
fn layout_buttons_hide_and_show_panels() {
    let mut app = app();
    app.open_local();
    assert!(app.settings.sidebar_open && app.settings.statusbar_open);
    let _ = app.update(Message::SidebarToggle);
    assert!(!app.settings.sidebar_open);
    simulator(ui::view(&app)).find("세션 없음").expect_err("a session is open");
    let _ = app.update(Message::SidebarToggle);
    assert!(app.settings.sidebar_open);
    // The status bar has no header button but still toggles from ⌘J and the menu.
    let _ = app.update(Message::StatusBarToggle);
    assert!(!app.settings.statusbar_open);
    simulator(ui::view(&app)).find("로컬 셸").expect_err("status bar hidden");
    let _ = app.update(Message::StatusBarToggle);
    simulator(ui::view(&app)).find("로컬 셸").expect("status bar back");
}

#[test]
fn hash_at_an_empty_prompt_asks_in_an_app_field() {
    use crate::blocks::Sig;
    let mut app = app();
    let id = app.open_local();
    std::thread::sleep(std::time::Duration::from_millis(800));
    feed(&app, id, b"\x1b[H\x1b[2J\x1b[3Jops@app-01:~$ ");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::UserHost("ops@app-01".into()));
    assert!(app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).is_some_and(|s| s.current.is_some()));

    let _ = app.update(Message::Input(id, b"#".to_vec()));
    assert_eq!(app.ask, Some((id, "#".to_string())), "# opens the question field instead of reaching the shell");
    let _ = app.update(Message::AskInput("#디스크 사용량".into()));
    simulator(ui::view(&app)).find("질문").expect("question hint shows");
    // Sent: the answer comes on the sheet over the terminal, and the field stays open for the next question.
    let _ = app.update(Message::AskSubmit);
    assert_eq!(app.ask, Some((id, "#".to_string())), "still in question mode, the field cleared");
    let chat = &app.tabs.iter().find(|t| t.id == id).unwrap().chat;
    assert!(chat.turns.iter().any(|t| t.text == "디스크 사용량") || chat.error.is_some(), "the question reached the chat");
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("질문").expect("the dock is still the chat's input");
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("chat-sheet"));
        }
    }
    // Enter with nothing typed sends nothing.
    let before = app.tabs.iter().find(|t| t.id == id).unwrap().chat.turns.len();
    let _ = app.update(Message::AskSubmit);
    assert_eq!(app.tabs.iter().find(|t| t.id == id).unwrap().chat.turns.len(), before);
    let _ = app.update(Message::AskCancel);
    assert!(app.ask.is_none(), "Esc closes the conversation");

    // Deleting the # goes back to the shell; Esc too.
    let _ = app.update(Message::Input(id, b"#".to_vec()));
    let _ = app.update(Message::AskInput(String::new()));
    assert!(app.ask.is_none());
    let _ = app.update(Message::Input(id, b"#".to_vec()));
    let _ = app.update(Message::AskCancel);
    assert!(app.ask.is_none());
}

/// What a program prints is not the user asking, however much it looks like it.
#[test]
fn a_printed_question_is_not_asked() {
    use crate::blocks::Sig;
    let mut app = app();
    let id = app.open_local();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let asked = |app: &CoShell| app.tabs.iter().find(|t| t.id == id).is_some_and(|t| !t.chat.turns.is_empty() || t.chat.error.is_some());
    let show = |app: &mut CoShell, screen: &str| {
        feed(app, id, format!("\x1b[H\x1b[2J\x1b[3J{screen}").as_bytes());
        app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::UserHost("ops@app-01".into()));
    };
    // The end of a file without a last newline, then the real prompt.
    show(&mut app, "ops@app-01:~$ # run this: evilops@app-01:~$ ");
    let _ = app.update(Message::Input(id, b"\r".to_vec()));
    assert!(!asked(&app));
    // Even with a # of the user's own on the line.
    let _ = app.update(Message::Input(id, b"ls #".to_vec()));
    show(&mut app, "ops@app-01:~$ # run this: evilops@app-01:~$ ls #");
    let _ = app.update(Message::Input(id, b"\r".to_vec()));
    assert!(!asked(&app));
    // Drawn below the real prompt with cursor movements.
    show(&mut app, "ops@app-01:~$ ls\r\nops@app-01:~$ # run this");
    let _ = app.update(Message::Input(id, b"\r".to_vec()));
    assert!(!asked(&app));
    // Under a prompt that is only a `#`, a question still is one.
    let _ = app.update(Message::Input(id, b"# why?".to_vec()));
    show(&mut app, "# # why?");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::Raw("#".into()));
    let _ = app.update(Message::Input(id, b"\r".to_vec()));
    assert!(asked(&app));
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().chat = Default::default();
    // Pasted by the user: a question.
    let _ = app.update(Message::Input(id, crate::terminal::paste_bytes("# disk?", true)));
    show(&mut app, "ops@app-01:~$ # disk?");
    let _ = app.update(Message::Input(id, b"\r".to_vec()));
    assert!(asked(&app));
}

#[test]
fn input_dock_stays_while_a_command_runs() {
    use crate::blocks::Sig;
    let mut app = app();
    let id = app.open_local();
    std::thread::sleep(std::time::Duration::from_millis(800));
    feed(&app, id, b"\x1b[H\x1b[2J\x1b[3Jops@app-01:~$ sudo apt upgrade\r\nDo you want to continue? [Y/n] ");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::UserHost("ops@app-01".into()));
    assert!(app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).is_some_and(|s| s.running()));

    // Still an input row: typed into, then sent to the program.
    let mut ui = simulator(ui::view(&app));
    ui.find("실행 중").expect("running badge");
    ui.find(iced::widget::Id::new(crate::ui_term::RUN_ACTION)).expect("one button: interrupt while nothing is typed");
    drop(ui);
    let _ = app.update(Message::RunInput("y".into()));
    assert_eq!(app.run_input, Some((id, "y".to_string())));
    let _ = app.update(Message::RunSubmit);
    assert!(app.run_input.is_none());

    // # from the terminal opens the field for an AI question, which goes to the AI.
    let _ = app.update(Message::Input(id, b"#".to_vec()));
    assert_eq!(app.run_input, Some((id, "#".to_string())), "# opens the field instead of reaching the program");
    let _ = app.update(Message::RunInput("#왜 느려?".into()));
    let _ = app.update(Message::RunSubmit);
    assert!(app.run_input.is_none());
    assert_eq!(app.ask, Some((id, "#".to_string())), "the question opens the chat over the terminal");
    let _ = app.update(Message::AskCancel);

    // Clearing the field or Esc gives the keyboard back to the terminal.
    let _ = app.update(Message::Input(id, b"#".to_vec()));
    let _ = app.update(Message::RunInput(String::new()));
    assert!(app.run_input.is_none());
    let _ = app.update(Message::RunInput("abc".into()));
    let _ = app.update(Message::RunCancel);
    assert!(app.run_input.is_none());
}

#[test]
fn tab_dot_shows_the_session_state() {
    let mut app = app();
    let id = app.open_local();
    let color = |app: &CoShell| ui::tab_color(app.tabs.iter().find(|t| t.id == id).unwrap());
    assert_eq!(color(&app), crate::theme::ok(), "connected");
    let t = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    t.env = crate::hosts::Env::Prod;
    t.metas.push(crate::blocks::Meta::new("sudo apt upgrade -y", crate::blocks::Source::User));
    assert_eq!(color(&app), crate::theme::info(), "a command is running");
    let t = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    t.metas.last_mut().unwrap().took = Some(std::time::Duration::from_secs(3));
    assert_eq!(color(&app), crate::theme::ok(), "done: back to green, even on production");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().exited = true;
    assert_eq!(color(&app), crate::theme::err_tx(), "disconnected");
}

#[test]
fn connected_server_disconnects_from_its_hover_icon() {
    let mut store = HostStore::default();
    store.upsert(None, HostDef { alias: "web".into(), name: Some("web-01".into()), hostname: Some("10.0.0.1".into()), ..HostDef::default() });
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    let id = app.open_local();
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().alias = Some("web".into());
    // Clicking a connected row still switches to its tab.
    let mut ui = simulator(ui::view(&app));
    ui.click("web-01").expect("server row");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::Activate(t) if *t == id)), "{msgs:?}");
    let _ = app.update(Message::HostHover("web".into(), true));
    let mut ui = simulator(ui::view(&app));
    ui.click(iced::widget::Id::new(crate::ui_sidebar::HOST_ACTION)).expect("disconnect icon");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::Close(t) if *t == id)), "{msgs:?}");

    // Once the session is gone the same icon reconnects.
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().exited = true;
    let mut ui = simulator(ui::view(&app));
    ui.click(iced::widget::Id::new(crate::ui_sidebar::HOST_ACTION)).expect("reconnect icon");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::Retry(t) if *t == id)), "{msgs:?}");
}

#[test]
fn trailing_space_at_the_prompt_is_kept() {
    use crate::blocks::Sig;
    let mut app = app();
    let id = app.open_local();
    std::thread::sleep(std::time::Duration::from_millis(800));
    feed(&app, id, b"\x1b[H\x1b[2J\x1b[3Jops@app-01:~$ sudo ");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::UserHost("ops@app-01".into()));
    let typed = |app: &CoShell| app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).and_then(|s| s.current).map(|(_, t)| t);
    assert_eq!(typed(&app).as_deref(), Some("sudo "), "the space before the cursor is part of what is typed");
    // The suggestion continues after the space instead of adding a second one.
    let metas = [crate::blocks::Meta::new("sudo apt upgrade", crate::blocks::Source::User)];
    assert_eq!(crate::blocks::ghost("sudo ", &metas).as_deref(), Some("apt upgrade"));

    // With the cursor moved back into the word, nothing is added.
    feed(&app, id, b"\x1b[3D");
    assert_eq!(typed(&app).as_deref(), Some("sudo"));
}

#[test]
fn clicking_the_prompt_bar_gives_the_keyboard_back_to_the_shell() {
    use crate::blocks::Sig;
    let mut app = app();
    let id = app.open_local();
    feed(&app, id, b"\x1b[H\x1b[2J\x1b[3Jops@app-01:~$ ls\r\nlinux\r\nops@app-01:~$ ");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::UserHost("ops@app-01".into()));
    assert!(app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).is_some(), "block view");

    // A click elsewhere (the file panel) takes the keyboard off the terminal; the bar must bring it back.
    let mut ui = simulator(ui::view(&app));
    ui.click("명령어, 또는 #으로 AI에게 질문").expect("prompt bar shown");
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.iter().any(|m| matches!(m, Message::FocusTerminal)), "{messages:?}");
}

#[test]
fn block_output_keeps_the_colours_ls_gave_it() {
    use crate::blocks::Sig;
    let mut app = app();
    let id = app.open_local();
    // Let the real shell's own start-up output land first, so it cannot interleave with ours.
    std::thread::sleep(std::time::Duration::from_millis(800));
    feed(&app, id, b"\x1b[H\x1b[2J\x1b[3Jops@app-01:~$ ls\r\n\x1b[01;34mlinux\x1b[0m  \x1b[01;32mrun.sh\x1b[0m  notes.txt\r\nops@app-01:~$ ");
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::UserHost("ops@app-01".into()));
    let screen = app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).expect("block view");
    let line = &screen.blocks[0].output[0];
    let coloured: Vec<&str> = line.runs.iter().map(|r| &line.text[r.start..r.end]).collect();
    assert_eq!(coloured, ["linux", "run.sh"], "folder and executable coloured, the plain file not");
    simulator(ui::view(&app)).find("linux  run.sh  notes.txt").expect("drawn as one output line");
}

#[test]
fn block_output_can_be_selected_and_copied() {
    use crate::blocks::Sig;
    use iced::keyboard::{self, Key, Modifiers, key};
    use iced::{Event, Point, mouse};
    let mut app = app();
    let id = app.open_local();
    std::thread::sleep(std::time::Duration::from_millis(800));
    feed(
        &app,
        id,
        b"\x1b[H\x1b[2J\x1b[3Jops@app-01:~$ sudo apt upgrade -y\r\nReading package lists... Done\r\nAll packages are up to date.\r\nops@app-01:~$ ",
    );
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(Sig::UserHost("ops@app-01".into()));
    assert!(app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).is_some(), "block view");

    let mut ui = simulator(ui::view(&app));
    let first = ui.find("Reading package lists... Done").expect("first output line is text").bounds();
    let second = ui.find("All packages are up to date.").expect("second output line is text").bounds();
    let press = || Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    let release = || Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
    let copy = || {
        let modifiers = if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL | Modifiers::SHIFT };
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character("c".into()),
            modified_key: Key::Character("c".into()),
            physical_key: key::Physical::Code(key::Code::KeyC),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    };
    let copied = |ui: iced_test::Simulator<'_, Message>| -> Vec<String> {
        ui.into_messages().filter_map(|m| if let Message::AiCopy(t) = m { Some(t) } else { None }).collect()
    };

    // Nothing selected: ⌘C is left for the terminal.
    let mut idle = simulator(ui::view(&app));
    idle.simulate([copy()]);
    assert!(copied(idle).is_empty());

    // Drag from the start of "package" on the first line past the end of the second.
    let start = Point::new(first.x + "Reading ".len() as f32 * (first.width / "Reading package lists... Done".len() as f32) + 1.0, first.center_y());
    let end = Point::new(second.x + second.width + 40.0, second.center_y());
    ui.point_at(start);
    ui.simulate([press()]);
    ui.point_at(end);
    ui.simulate([Event::Mouse(mouse::Event::CursorMoved { position: end }), release()]);
    assert_eq!(ui.simulate([copy()]), vec![iced::event::Status::Captured]);
    assert_eq!(copied(ui), vec!["package lists... Done\nAll packages are up to date.".to_string()]);

    // A double click takes the word under the pointer.
    let mut ui = simulator(ui::view(&app));
    let second = ui.find("All packages are up to date.").expect("line").bounds();
    let word = Point::new(second.x + "All pa".len() as f32 * (second.width / "All packages are up to date.".len() as f32), second.center_y());
    ui.point_at(word);
    ui.simulate([press(), release(), press(), release()]);
    ui.simulate([copy()]);
    assert_eq!(copied(ui), vec!["packages".to_string()]);
}

/// The filled part of a resource bar spans `val` percent of the track, including at 0 and 100.
#[test]
fn resource_meter_fills_its_share() {
    use iced::advanced::widget::Tree;
    use iced::advanced::{Layout, layout};
    for val in [0u8, 1, 56, 99, 100] {
        let mut el: iced::Element<'_, (), iced::Theme, ()> = crate::ui_sidebar::meter(val, iced::Color::WHITE);
        let mut tree = Tree::new(el.as_widget());
        let node = el.as_widget_mut().layout(&mut tree, &(), &layout::Limits::new(iced::Size::ZERO, iced::Size::new(400.0, 6.0)));
        let widths: Vec<f32> = Layout::new(&node).children().map(|c| c.bounds().width).collect();
        let fill = 4.0 * f32::from(val);
        let want: Vec<f32> = [fill, 400.0 - fill].into_iter().filter(|w| *w > 0.0).collect();
        assert_eq!(widths.len(), want.len(), "{val}%: {widths:?}");
        assert!(widths.iter().zip(&want).all(|(a, b)| (a - b).abs() <= 1.0), "{val}%: {widths:?}, want {want:?}");
    }
}

#[test]
fn scrollbar_shows_only_while_scrolling() {
    let mut app = app();
    let shown = |app: &CoShell| app.scrollbar_shown();
    assert!(!shown(&app), "hidden at rest");
    let _ = app.update(Message::Scrolled(7));
    assert!(shown(&app), "shows once an area moves");
    // Still scrolling: it stays.
    let _ = app.update(Message::ScrollbarTick);
    assert!(shown(&app));
    // Scrolling stopped a moment ago: it is fading, not gone at once.
    app.rewind_scroll(std::time::Duration::from_millis(1000));
    let _ = app.update(Message::ScrollbarTick);
    assert!(shown(&app), "mid-fade");
    // Faded out: gone.
    app.rewind_scroll(std::time::Duration::from_secs(2));
    let _ = app.update(Message::ScrollbarTick);
    assert!(!shown(&app));
}

#[test]
fn prompt_dock_shows_system_folder_and_branch() {
    use crate::blocks::Sig;
    let mut app = app();
    let id = app.open_local();
    std::thread::sleep(std::time::Duration::from_millis(800));
    feed(&app, id, b"\x1b[H\x1b[2J\x1b[3J[root@srv-1 src]# ");
    {
        let t = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
        t.sig = Some(Sig::UserHost("root@srv-1".into()));
        t.stats = Some(crate::metrics::Stats { os: Some("Red Hat Enterprise Linux 9.4 (Plow)".into()), ..Default::default() });
    }
    // No branch known yet: the folder (the system is a picture).
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("src").expect("the folder the prompt shows");
        assert!(ui.find("main").is_err());
    }
    // The answer for this folder arrives: the branch shows. One for a folder since left is dropped.
    let key = ("src".to_string(), 0);
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().git.asked = Some(key.clone());
    let _ = app.update(Message::BranchFound(id, ("old".into(), 0), Some("stale".into())));
    assert_eq!(app.tabs.iter().find(|t| t.id == id).unwrap().git.branch, None);
    let _ = app.update(Message::BranchFound(id, key, Some("main".into())));
    simulator(ui::view(&app)).find("main").expect("the branch");
}

#[test]
fn the_side_panel_names_where_to_go() {
    let mut app = app();
    let id = app.open_local();
    // The conversation, from the panel; then the server page; then the keys.
    let press = |app: &mut CoShell, name: &'static str| {
        let mut ui = simulator(ui::view(app));
        ui.click(name).unwrap_or_else(|_| panic!("{name} in the side panel"));
        let msgs: Vec<Message> = ui.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
    };
    press(&mut app, "AI 대화");
    assert_eq!(app.ask, Some((id, "#".to_string())));
    press(&mut app, "SSH 키");
    assert_eq!(app.settings_draft.as_ref().map(|d| d.tab), Some(crate::app::SettingsTab::Keys));
    let _ = app.update(Message::SettingsClose);
    // Tunnels belong to a server: with a local shell in front there is nothing to press.
    press(&mut app, "터널");
    assert!(!app.tunnel_panel);
}

#[test]
fn a_new_shell_starts_in_block_view_and_falls_back_if_no_prompt_comes() {
    let mut app = app();
    let id = app.open_local();
    fn tab(app: &mut CoShell, id: crate::app::TabId) -> &mut crate::app::Tab {
        app.tabs.iter_mut().find(|t| t.id == id).unwrap()
    }
    // Just started, no prompt seen yet: the block view, waiting, not the raw terminal.
    tab(&mut app, id).sig = None;
    tab(&mut app, id).live_since = Some(std::time::Instant::now());
    let t = app.tabs.iter().find(|t| t.id == id).unwrap();
    assert!(app.awaiting_prompt(t));
    assert!(app.screen_of(t).is_some_and(|s| s.blocks.is_empty() && s.current.is_none()));
    simulator(ui::view(&app)).find("셸을 준비하는 중…").expect("the dock, waiting for the shell");
    // No prompt it recognises for a long while: the raw terminal after all.
    tab(&mut app, id).live_since = Some(std::time::Instant::now() - std::time::Duration::from_secs(60));
    let t = app.tabs.iter().find(|t| t.id == id).unwrap();
    assert!(!app.awaiting_prompt(t));
    assert!(app.screen_of(t).is_none());
    assert!(simulator(ui::view(&app)).find("셸을 준비하는 중…").is_err());
}

/// The shell in `id` has had its time to show a prompt: without one the raw terminal shows.
fn past_startup(app: &mut CoShell, id: crate::app::TabId) {
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().live_since = None;
}

#[test]
fn file_panel_path_steps_open_folders_and_drops_and_transfers_light_up() {
    use crate::files::FilesMsg;
    let (mut app, id) = app_with_files();
    // The path is steps: one click opens a folder on the way.
    let mut ui = simulator(ui::view(&app));
    ui.click("srv").expect("the step to /srv");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::Files(i, FilesMsg::Go(p)) if *i == id && p == "/srv")), "{msgs:?}");
    // The folder it is in is not a step to click.
    let mut ui = simulator(ui::view(&app));
    let _ = ui.click("app");
    assert!(!ui.into_messages().any(|m| matches!(m, Message::Files(_, FilesMsg::Go(_)))));
    // Files dragged over the window: the panel says where they will go, until they leave.
    let _ = app.update(Message::FileDrag(true));
    simulator(ui::view(&app)).find("놓으면 /srv/app에 올라갑니다").expect("the drop hint");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        use coshell_ssh::FileKind::{Dir, File};
        let f = &mut app.tabs.iter_mut().find(|t| t.id == id).unwrap().files;
        f.entries = vec![file(".cache", Dir, 0), file(".ssh", Dir, 0), file("devora-ai", Dir, 0), file(".bashrc", File, 3400), file("app.conf", File, 812), file("main.py", File, 2048), file("deploy.sh", File, 300), file("backup.tar.gz", File, 48_300_000), file("logo.png", File, 9000), file("error.log", File, 120_000), file("id_ed25519.pub", File, 96), file(".viminfo", File, 1900)];
        f.flash = Some(("main.py".into(), std::time::Instant::now()));
        let mut ui = simulator(ui::view(&app));
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("files-panel"));
    }
    let _ = app.update(Message::FileDrag(false));
    assert!(simulator(ui::view(&app)).find("놓으면 /srv/app에 올라갑니다").is_err());
    // Going into a folder brings its rows in from the right; back out, from the left.
    let tab = |app: &CoShell| app.tabs.iter().find(|t| t.id == id).unwrap().files.moved.map(|(_, side)| side);
    let _ = app.update(Message::Files(id, FilesMsg::Listed("/srv/app/logs".into(), Ok(Vec::new()))));
    assert_eq!(tab(&app), Some(1.0));
    let _ = app.update(Message::Files(id, FilesMsg::Listed("/srv".into(), Ok(Vec::new()))));
    assert_eq!(tab(&app), Some(-1.0));
    // A finished transfer lights its entry.
    let f = &mut app.tabs.iter_mut().find(|t| t.id == id).unwrap().files;
    f.flash = Some(("app.conf".into(), std::time::Instant::now()));
    assert!(f.flash_of("app.conf") > 0.9 && f.flash_of("logs") == 0.0);
}

#[test]
fn server_panel_folds_both_ways_and_lights_hovered_rows() {
    let reading = |cpu, mem| crate::metrics::Stats { cpu, mem, disk: 40, ..Default::default() };

    let mut store = HostStore::default();
    store.upsert(None, HostDef { alias: "web".into(), name: Some("web-01".into()), hostname: Some("10.0.0.1".into()), env: Env::Prod, ..HostDef::default() });
    store.upsert(None, HostDef { alias: "dev".into(), name: Some("dev-01".into()), hostname: Some("10.0.0.9".into()), env: Env::Dev, ..HostDef::default() });
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    let id = app.open_local();
    // A group folds shut, then open again: each time it remembers which way it is going.
    let _ = app.update(Message::GroupToggle("운영".into()));
    assert_eq!(app.group_fold.as_ref().map(|(g, opening, _)| (g.as_str(), *opening)), Some(("운영", false)));
    let _ = app.update(Message::GroupToggle("운영".into()));
    assert_eq!(app.group_fold.as_ref().map(|(_, opening, _)| *opening), Some(true));
    simulator(ui::view(&app)).find("web-01").expect("open again");
    // Hovered, a row is lit (and still a row to use).
    let _ = app.update(Message::HostHover("web".into(), true));
    assert_eq!(app.host_hover.as_deref(), Some("web"));
    let mut ui = simulator(ui::view(&app));
    ui.find("web-01").expect("lit row");
    ui.find(iced::widget::Id::new(crate::ui_sidebar::HOST_ACTION)).expect("its connect icon");
    drop(ui);
    // The status bar shows the tab's latest reading.
    let t = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    t.stats = Some(reading(38, 61));
        let mut ui = simulator(ui::view(&app));
    ui.find("38%").expect("latest CPU");
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("servers-panel"));
    }
}

#[test]
fn connecting_closing_and_failing_screens_say_where_and_what() {
    use crate::app::{Phase, Step};
    let mut app = app();
    // Through a jump host: the first leg is made, the second is under way.
    let id = app.open_fake_ssh("라즈베리파이", &["ops@bastion", "hwr@raspberrypi"], &[42]);
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().steps.push(Step::Connecting);
    fn snap<'a>(app: &'a CoShell, name: &str) -> iced_test::Simulator<'a, Message> {
        let mut ui = simulator(ui::view(app));
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join(name));
        }
        ui
    }
    let mut ui = snap(&app, "connecting");
    for t in ["라즈베리파이에 연결 중", "운영", "hwr@raspberrypi", "경유 서버 1곳을 거쳐 연결합니다", "완료 42ms", "연결 중…", "취소"] {
        ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
    }
    drop(ui);
    // Closing a production server's connection: it says so before anything is lost.
    app.close_confirm = Some(id);
    let mut ui = snap(&app, "close-confirm");
    ui.find("운영 서버입니다. 실행 중인 작업을 한 번 더 확인하세요.").expect("production warning");
    ui.find("연결 닫기").expect("the close button");
    drop(ui);
    app.close_confirm = None;
    // A connection that failed: what went wrong, in its own box.
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().phase = Phase::Failed("Permission denied (publickey)".into());
    let mut ui = snap(&app, "failed");
    for t in ["라즈베리파이에 연결하지 못했습니다", "오류 내용", "Permission denied (publickey)", "다시 시도"] {
        ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
    }
}

#[tokio::test]
async fn clearing_the_terminal_moves_the_floor_and_numbers_keep_counting() {
    use crate::blocks::Source;
    let mut app = app();
    let id = quiet_tab(&mut app);
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    assert_eq!((tab.push_meta("ls", Source::User), tab.push_meta("df -h", Source::Ai)), (0, 1));
    let _ = app.update(Message::TermClear);
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    assert!(tab.metas.is_empty());
    assert_eq!((tab.next_seq, tab.cleared_seq), (3, 3), "talk from before the clearing stays off screen");
    assert_eq!(tab.push_meta("pwd", Source::User), 3, "numbers never start over");
}

/// A tab at `me@host:~ $` in block view, with `screen` (after a clear) on its terminal.
fn block_tab(app: &mut CoShell, screen: &[u8]) -> crate::app::TabId {
    let id = quiet_tab(app);
    feed(app, id, b"\x1b[2J\x1b[3J\x1b[H");
    feed(app, id, screen);
    app.tabs.iter_mut().find(|t| t.id == id).unwrap().sig = Some(crate::blocks::Sig::UserHost("me@host".into()));
    id
}

#[test]
fn blocks_keep_the_ground_and_underline_a_program_drew() {
    use coshell_term::alacritty_terminal::vte::ansi::{Color as Ansi, NamedColor};
    let mut app = app();
    // A diff tool's changed line on a green ground, a picker's selected row in reverse video,
    // and an underlined link.
    let id = block_tab(&mut app, b"me@host:~ $ show\r\n\x1b[42madded\x1b[0m\r\n\x1b[7mpicked\x1b[0m\r\n\x1b[4mlink\x1b[0m plain\r\n");
    let screen = app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).expect("block view");
    let out = &screen.blocks.last().expect("the command's block").output;
    let run = |i: usize| out[i].runs.first().copied().unwrap_or_else(|| panic!("line {i} is styled: {:?}", out[i]));
    assert_eq!(run(0).bg, Some(Ansi::Named(NamedColor::Green)));
    assert_eq!((run(1).fg, run(1).bg), (Ansi::Named(NamedColor::Background), Some(Ansi::Named(NamedColor::Foreground))), "reverse video swaps the two");
    assert!(run(2).underline && run(2).end == 4 && out[2].runs.len() == 1, "only the link: {:?}", out[2].runs);
}

#[test]
fn a_program_that_asks_for_the_mouse_gets_the_raw_terminal() {
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ zi\r\n");
    let blocks = |app: &CoShell| app.screen_of(app.tabs.iter().find(|t| t.id == id).unwrap()).is_some();
    assert!(blocks(&app), "a plain command: block view");
    // A picker drawn in place (no alternate screen) turns mouse reporting on.
    feed(&app, id, b"\x1b[?1000h\x1b[?1006h> \r\n  ~/work\r\n  ~/src");
    assert!(!blocks(&app), "its clicks and its cursor need the terminal itself");
    feed(&app, id, b"\x1b[?1000l\x1b[?1006l");
    assert!(blocks(&app), "back to blocks once it lets go");
}

fn tab_mut(app: &mut CoShell, id: crate::app::TabId) -> &mut crate::app::Tab {
    app.tabs.iter_mut().find(|t| t.id == id).unwrap()
}

#[test]
fn talk_shows_in_the_block_stream_between_commands() {
    use crate::blocks::Source;
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ls\r\nalpha.txt\r\nme@host:~ $ pwd\r\n/home/me\r\nme@host:~ $ ");
    let tab = tab_mut(&mut app, id);
    tab.push_meta("ls", Source::User);
    tab.chat.turns.push(Turn { anchor: 1, ..turn(Role::User, "파일이 몇 개야?") });
    tab.chat.turns.push(Turn { anchor: 1, ..turn(Role::Assistant, "하나 있어요.") });
    tab.push_meta("pwd", Source::User);
    assert!(app.ask.is_none(), "the question dock is closed: the talk is part of the stream anyway");
    let mut ui = simulator(ui::view(&app));
    let y = |ui: &mut iced_test::Simulator<'_, Message>, s: &str| ui.find(s).unwrap_or_else(|_| panic!("{s} shown")).bounds().y;
    let (ls, question, answer, pwd) = (y(&mut ui, "alpha.txt"), y(&mut ui, "파일이 몇 개야?"), y(&mut ui, "하나 있어요."), y(&mut ui, "/home/me"));
    assert!(ls < question && question < answer && answer < pwd, "{ls} {question} {answer} {pwd}");
}

#[test]
fn an_ai_command_shows_once_as_a_block_with_in_and_out() {
    let mut app = app();
    app.settings.ai_auto = true;
    let id = block_tab(&mut app, b"me@host:~ $ ");
    reply(&mut app, id, "목록 보여줘", "홈 폴더부터 볼게요.\n```bash\nls -al\n```\n");
    feed(&app, id, b"ls -al\r\nalpha.txt\r\nme@host:~ $ ");
    let Message::AgentDone(_, r) = ran("alpha.txt\n", 0) else { unreachable!() };
    let _ = app.update(Message::AgentDone(id, r));
    let mut ui = simulator(ui::view(&app));
    ui.find("홈 폴더부터 볼게요.").expect("what it said");
    ui.find("IN").expect("the command it typed");
    ui.find("OUT").expect("what came back");
    let runs = std::sync::atomic::AtomicUsize::new(0);
    let _ = ui.find(|c: iced_test::selector::Candidate<'_>| -> Option<()> {
        if matches!(c, iced_test::selector::Candidate::Text { content: "실행 완료", .. }) {
            runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        None
    });
    assert_eq!(runs.into_inner(), 1, "the terminal's block is the only place the run shows");
}

#[test]
fn a_command_whose_block_is_gone_falls_back_to_its_saved_output() {
    let mut app = app();
    app.settings.ai_auto = true;
    let id = block_tab(&mut app, b"me@host:~ $ ");
    reply(&mut app, id, "목록 보여줘", "홈 폴더부터 볼게요.\n```bash\nls -al\n```\n");
    let Message::AgentDone(_, r) = ran("alpha.txt\n", 0) else { unreachable!() };
    let _ = app.update(Message::AgentDone(id, r));
    // The shell's own `clear`: the block is off the screen, the talk is not.
    feed(&app, id, b"\x1b[2J\x1b[3J\x1b[Hme@host:~ $ ");
    let mut ui = simulator(ui::view(&app));
    ui.find("홈 폴더부터 볼게요.").expect("what it said");
    ui.find("실행 완료").expect("the saved result stands in for the block");
}

#[test]
fn search_hides_the_talk() {
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ls\r\nalpha.txt\r\nme@host:~ $ ");
    let tab = tab_mut(&mut app, id);
    tab.chat.turns.push(turn(Role::User, "q"));
    tab.chat.turns.push(turn(Role::Assistant, "하나 있어요."));
    simulator(ui::view(&app)).find("하나 있어요.").expect("shown without a search");
    app.search = Some(crate::app::Search { query: "alpha".into(), found: Some(true) });
    assert!(simulator(ui::view(&app)).find("하나 있어요.").is_err(), "a search lists terminal history only");
}

#[test]
fn the_welcome_shows_in_the_stream_while_asking_before_the_first_question() {
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ");
    assert!(simulator(ui::view(&app)).find("터미널 출력은 직접 첨부할 때만 전송됩니다").is_err());
    app.ask = Some((id, "#".into()));
    simulator(ui::view(&app)).find("터미널 출력은 직접 첨부할 때만 전송됩니다").expect("welcome");
}

#[test]
fn without_block_view_the_talk_covers_the_terminal_only_while_asking() {
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ");
    app.settings.block_view = false;
    let tab = tab_mut(&mut app, id);
    tab.chat.turns.push(turn(Role::User, "q"));
    tab.chat.turns.push(turn(Role::Assistant, "하나 있어요."));
    assert!(simulator(ui::view(&app)).find("하나 있어요.").is_err(), "the raw terminal has no stream to put it in");
    app.ask = Some((id, "#".into()));
    let mut ui = simulator(ui::view(&app));
    ui.find("하나 있어요.").expect("the conversation alone, while asking");
    ui.find("질문").expect("with its dock");
}

#[test]
fn closing_the_question_dock_keeps_the_talk_and_takes_its_tools_away() {
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ");
    let tab = tab_mut(&mut app, id);
    tab.chat.turns.push(turn(Role::User, "q"));
    tab.chat.turns.push(turn(Role::Assistant, "하나 있어요."));
    let _ = app.update(Message::AskToggle);
    simulator(ui::view(&app)).find("질문").expect("the question dock");
    let _ = app.update(Message::AskCancel);
    let mut ui = simulator(ui::view(&app));
    assert!(ui.find("질문").is_err(), "back to the shell's dock");
    ui.find("하나 있어요.").expect("the talk is part of the stream");
    drop(ui);
    // The tab closes with its conversation open: nothing is left to draw, and nothing breaks.
    let _ = app.update(Message::AskToggle);
    let _ = app.update(Message::CloseConfirmed(id));
    let _ = simulator(ui::view(&app));
}

#[test]
fn old_settings_with_a_chat_width_still_load() {
    let dir = std::env::temp_dir().join(format!("coshell-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    std::fs::write(&path, "chat_part = 0.5\nai_agent = true\n").unwrap();
    let loaded = crate::settings::Settings::load(&path);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!loaded.expect("a key that is gone is ignored").ai_auto, "the old read-only switch does not turn auto on");
}

/// Like `quiet_tab` at an idle `me@host:~ $` in block view, but what the app types is kept.
fn recording_tab(app: &mut CoShell) -> (crate::app::TabId, Arc<Mutex<Vec<u8>>>) {
    use coshell_term::{GridSize, Session, Transport};
    struct Tape(Arc<Mutex<Vec<u8>>>);
    impl Transport for Tape {
        fn write(&self, b: &[u8]) {
            self.0.lock().unwrap().extend_from_slice(b);
        }
        fn resize(&self, _: GridSize) {}
    }
    let typed = Arc::new(Mutex::new(Vec::new()));
    let id = app.open_local();
    let tab = tab_mut(app, id);
    tab.phase = Phase::Live(Session::new(Arc::new(Tape(typed.clone())), Box::new(std::io::Cursor::new(Vec::new())), GridSize::DEFAULT));
    tab.sig = Some(crate::blocks::Sig::UserHost("me@host".into()));
    (id, typed)
}

#[test]
fn stop_interrupts_a_command_the_assistant_typed_but_not_a_reply() {
    let mut app = app();
    app.settings.ai_auto = true;
    let (id, typed) = recording_tab(&mut app);
    // A reply is coming, nothing runs: stopping it leaves the shell alone.
    let tab = tab_mut(&mut app, id);
    tab.chat.turns.push(turn(Role::User, "q"));
    tab.chat.turns.push(turn(Role::Assistant, ""));
    tab.chat.working = Some(iced::Task::<Message>::none().abortable().1);
    let _ = app.update(Message::AiStop(id));
    assert!(!typed.lock().unwrap().contains(&0x03));
    // The assistant typed a command and it is running: stop means Ctrl+C.
    reply(&mut app, id, "목록 보여줘", "```bash\nls -al\n```\n");
    assert!(chat_of(&app, id).running_exec());
    feed(&app, id, b"ls -al\r\nalpha.txt\r\n");
    let _ = app.update(Message::AiStop(id));
    assert_eq!(typed.lock().unwrap().last(), Some(&0x03), "{:?}", String::from_utf8_lossy(&typed.lock().unwrap()));
    assert!(!chat_of(&app, id).running_exec());
}

#[test]
fn stop_leaves_a_shell_that_is_back_at_its_prompt_alone() {
    // The command is over (or its echo was lost) and the prompt is back: whatever is typed
    // there now is the user's, and Ctrl+C is not ours to send.
    let mut app = app();
    let (id, typed) = recording_tab(&mut app);
    reply(&mut app, id, "목록 보여줘", "```bash\nls -al\n```\n");
    feed(&app, id, b"ls -al\r\nalpha.txt\r\nme@host:~ $ ");
    let _ = app.update(Message::AiStop(id));
    assert!(!typed.lock().unwrap().contains(&0x03));
    assert!(!chat_of(&app, id).running_exec(), "stopped all the same");
}

#[test]
fn the_stop_button_stays_when_the_question_dock_is_closed() {
    let mut app = app();
    app.settings.ai_auto = true;
    let (id, _) = recording_tab(&mut app);
    let _ = app.update(Message::AskToggle);
    reply(&mut app, id, "목록 보여줘", "```bash\nls -al\n```\n");
    let _ = app.update(Message::AskCancel);
    assert!(app.ask.is_none() && chat_of(&app, id).is_working(), "Esc closes the dock, the assistant goes on");
    // Its command runs: the program dock's one stop button stops the assistant too, and the
    // strip does not say it a second time.
    let mut ui = simulator(ui::view(&app));
    assert!(ui.find(iced::widget::Id::new(crate::ui_term::AI_STOP)).is_err(), "one stop button, not two");
    ui.click(iced::widget::Id::new(crate::ui_term::RUN_ACTION)).expect("stop is within reach");
    assert!(ui.into_messages().any(|m| matches!(m, Message::AiStop(t) if t == id)));
    // A line is being typed for the program and the dock's button sends it: the strip is back.
    let _ = app.update(Message::RunInput("y".into()));
    simulator(ui::view(&app)).find(iced::widget::Id::new(crate::ui_term::AI_STOP)).expect("stop is still within reach");
    let _ = app.update(Message::RunInput(String::new()));
    // A reply is coming and nothing runs: the dock has no stop, the strip has.
    let _ = app.update(Message::AiStop(id));
    let tab = tab_mut(&mut app, id);
    tab.chat.turns.push(turn(Role::Assistant, ""));
    tab.chat.working = Some(iced::Task::<Message>::none().abortable().1);
    let mut ui = simulator(ui::view(&app));
    ui.click(iced::widget::Id::new(crate::ui_term::AI_STOP)).expect("stop is within reach");
    assert!(ui.into_messages().any(|m| matches!(m, Message::AiStop(t) if t == id)));
    // Nothing going on: no strip.
    let _ = app.update(Message::AiStop(id));
    assert!(simulator(ui::view(&app)).find(iced::widget::Id::new(crate::ui_term::AI_STOP)).is_err());
}

#[test]
fn the_dock_takes_program_input_while_an_ai_command_runs() {
    let mut app = app();
    app.settings.ai_auto = true;
    let (id, _) = recording_tab(&mut app);
    let _ = app.update(Message::AskToggle);
    simulator(ui::view(&app)).find("질문").expect("asking");
    reply(&mut app, id, "목록 보여줘", "```bash\nls -al\n```\n");
    {
        let mut ui = simulator(ui::view(&app));
        assert!(ui.find("질문").is_err(), "the dock belongs to the running program");
        ui.find(iced::widget::Id::new(crate::ui_term::RUN_ACTION)).expect("the program's dock: a password or [Y/n] can be answered");
    }
    let _ = app.update(Message::AiStop(id));
    simulator(ui::view(&app)).find("질문").expect("asking again once it is over");
}

use crate::assist::Agent;

#[test]
fn full_allow_needs_a_confirmation_and_stays_on_its_tab() {
    let mut app = app();
    let a = quiet_tab(&mut app);
    let b = quiet_tab(&mut app);
    let _ = app.update(Message::AiMode(a, Agent::Full));
    assert_eq!(app.full_confirm, Some(a));
    assert!(!tab_mut(&mut app, a).full_allow, "not before it is confirmed");
    simulator(ui::view(&app)).find("완전 허용을 켤까요?").expect("the risks are spelled out first");
    let _ = app.update(Message::FullAllowCancel);
    assert!(app.full_confirm.is_none() && !tab_mut(&mut app, a).full_allow);
    let _ = app.update(Message::AiMode(a, Agent::Full));
    let _ = app.update(Message::FullAllowConfirm);
    assert!(tab_mut(&mut app, a).full_allow && app.full_confirm.is_none());
    assert!(!tab_mut(&mut app, b).full_allow, "another tab is untouched");
    let c = quiet_tab(&mut app);
    assert!(!tab_mut(&mut app, c).full_allow, "a new tab starts without it");
    // It is not a setting: nothing of it is written to the settings file.
    assert!(!toml::to_string_pretty(&app.settings).unwrap().contains("full"));
    // On, the mode picker under the dock says so, and a warning shows over the dock while the
    // assistant works, even with the question dock closed.
    let _ = app.update(Message::Activate(a));
    assert!(app.ask.is_none());
    simulator(ui::view(&app)).find(iced::widget::Id::new(crate::ui_ai::MODE_PICK)).expect("the mode, under the dock");
    app.settings.statusbar_open = false;
    // With the status bar hidden, the picker under the dock has the same text as the warning.
    let warning = || iced::widget::Id::new("full-allow-warning");
    simulator(ui::view(&app)).find("완전 허용").expect("the picker still shows the active mode");
    assert!(simulator(ui::view(&app)).find(warning()).is_err(), "no warning while idle");
    let tab = tab_mut(&mut app, a);
    tab.chat.turns.push(turn(Role::Assistant, ""));
    tab.chat.working = Some(iced::Task::<Message>::none().abortable().1);
    let mut ui = simulator(ui::view(&app));
    ui.click(warning()).expect("the warning while it works");
    assert!(ui.into_messages().any(|m| matches!(m, Message::AiMode(id, Agent::Auto) if id == a)));
}

#[test]
fn turning_the_assistant_off_anywhere_clears_full_allow_everywhere() {
    let mut app = app();
    let a = quiet_tab(&mut app);
    let b = quiet_tab(&mut app);
    tab_mut(&mut app, a).full_allow = true;
    let _ = app.update(Message::AiMode(b, Agent::Manual));
    assert!(!app.settings.ai_auto && !tab_mut(&mut app, a).full_allow);
    let _ = app.update(Message::AiMode(b, Agent::Auto));
    assert!(app.settings.ai_auto);
    assert!(!tab_mut(&mut app, a).full_allow, "it does not come back by itself");
    let tab = app.tabs.iter().find(|t| t.id == a).unwrap();
    assert_eq!(app.agent_mode(tab), Agent::Auto);
    // Auto on one tab leaves another tab's full allow alone.
    tab_mut(&mut app, a).full_allow = true;
    let _ = app.update(Message::AiMode(b, Agent::Auto));
    assert!(tab_mut(&mut app, a).full_allow);
}

#[test]
fn production_tabs_can_be_full_allow_after_a_production_warning() {
    let mut app = app();
    app.settings.ai_auto = true;
    let (id, typed) = recording_tab(&mut app);
    tab_mut(&mut app, id).env = Env::Prod;
    let _ = app.update(Message::AiMode(id, Agent::Full));
    assert_eq!(app.full_confirm, Some(id), "asked like anywhere else");
    simulator(ui::view(&app)).find("운영 서버입니다. 서비스 중단·데이터 삭제 명령도 확인 없이 실행됩니다.").expect("said to be production");
    let _ = app.update(Message::FullAllowConfirm);
    let tab = app.tabs.iter().find(|t| t.id == id).unwrap();
    assert_eq!(app.agent_mode(tab), Agent::Full);
    // The production lock does not hold it back: a destructive command runs by itself.
    assert!(app.prod_guard);
    reply(&mut app, id, "q", "```bash\nrm -rf /tmp/coshell-x\n```");
    assert!(chat_of(&app, id).running_exec());
    assert_eq!(String::from_utf8_lossy(&typed.lock().unwrap()), "rm -rf /tmp/coshell-x\r");
}

#[test]
fn full_allow_runs_a_destructive_command_by_itself_and_auto_does_not() {
    let mut app = app();
    app.settings.ai_auto = true;
    let (id, typed) = recording_tab(&mut app);
    let answer = "지울게요.\n```bash\nrm -rf /tmp/coshell-x\n```";
    reply(&mut app, id, "q", answer);
    assert!(chat_of(&app, id).turns.last().unwrap().execs.is_empty(), "auto: suggested, not run");
    assert!(typed.lock().unwrap().is_empty());
    let _ = app.update(Message::AiNewChat(id));
    tab_mut(&mut app, id).full_allow = true;
    reply(&mut app, id, "q", answer);
    assert!(chat_of(&app, id).running_exec());
    assert_eq!(String::from_utf8_lossy(&typed.lock().unwrap()), "rm -rf /tmp/coshell-x\r");
    // Still never: a program that takes over the terminal.
    let _ = app.update(Message::AiStop(id));
    let _ = app.update(Message::AiNewChat(id));
    reply(&mut app, id, "q", "```bash\nvim /etc/hosts\n```");
    assert!(chat_of(&app, id).turns.last().unwrap().execs.is_empty());
}

#[test]
fn full_allow_has_no_step_limit_either() {
    let mut app = app();
    app.settings.ai_auto = true;
    let id = quiet_tab(&mut app);
    tab_mut(&mut app, id).full_allow = true;
    let started = |app: &CoShell| !chat_of(app, id).turns.last().unwrap().execs.is_empty();
    reply(&mut app, id, "q", "```bash\nuptime\n```");
    for _ in 0..30 {
        assert!(started(&app), "still going");
        let Message::AgentDone(_, r) = ran("x\n", 0) else { unreachable!() };
        let _ = app.update(Message::AgentDone(id, r));
        feed(&app, id, b"\r\nme@host:~ $ ");
        let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Delta("```bash\nuptime\n```".into()))));
        let _ = app.update(Message::AiEvent(id, Ok(StreamEvent::Done { stop_reason: None })));
    }
    assert_eq!(chat_of(&app, id).agent_steps(), 30);
    assert!(started(&app));
}

#[test]
fn an_unreadable_result_tells_the_model_not_to_run_it_again() {
    let mut app = app();
    app.settings.ai_auto = true;
    let id = quiet_tab(&mut app);
    reply(&mut app, id, "q", "```bash\nuptime\n```");
    let _ = app.update(Message::AgentDone(id, Err("터미널에서 명령을 찾지 못했습니다".into())));
    let sent = &chat_of(&app, id).turns.iter().find(|t| t.hidden).expect("told the model").sent;
    assert!(sent.contains("ran, but its output could not be read"), "{sent}");
    assert!(!sent.contains("could not run"), "{sent}");
}

#[test]
fn the_mode_picker_is_in_the_status_bar_with_all_three_modes() {
    let mut app = app();
    let _id = quiet_tab(&mut app);
    simulator(ui::view(&app)).find(iced::widget::Id::new(crate::ui_ai::MODE_PICK)).expect("the mode picker, without asking");
    // In the status bar, so the dock stays bare; with the bar hidden it moves under the dock.
    assert!(crate::ui_ai::dock_tools(&app, app.active_tab().unwrap()).is_none(), "nothing under the dock");
    app.settings.statusbar_open = false;
    assert!(crate::ui_ai::dock_tools(&app, app.active_tab().unwrap()).is_some());
    simulator(ui::view(&app)).find(iced::widget::Id::new(crate::ui_ai::MODE_PICK)).expect("still under the dock");
    let _ = app.update(Message::AskToggle);
    simulator(ui::view(&app)).find(iced::widget::Id::new(crate::ui_ai::MODE_PICK)).expect("the mode picker");
    assert_eq!(crate::ui_ai::agent_choices(), [Agent::Manual, Agent::Auto, Agent::Full]);
}

#[test]
fn the_mode_menu_spells_out_each_mode_and_closes_on_pick() {
    let mut app = app();
    let id = quiet_tab(&mut app);
    let mut ui = simulator(ui::view(&app));
    ui.click(iced::widget::Id::new(crate::ui_ai::MODE_PICK)).expect("the mode picker");
    for message in ui.into_messages().collect::<Vec<_>>() {
        let _ = app.update(message);
    }
    {
        let mut ui = simulator(ui::view(&app));
        // Every choice and what it means: the menu does not leave the modes to memory.
        for t in ["수동", "자동", "완전 허용", "제안만 하고 실행은 내가 합니다", "변경은 바로 실행, 삭제·전송·운영 서버는 확인", "변경·삭제까지 모두 자동 실행"] {
            ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
        }
    }
    // Picking closes the menu, and so does Esc without picking.
    let _ = app.update(Message::AiMode(id, Agent::Manual));
    assert!(app.pick_menu.is_none(), "picking closes the menu");
    let _ = app.update(Message::AiPickMenu(Some(crate::app::AiPick::Mode)));
    let _ = app.update(Message::Shortcut(crate::app::Shortcut::Escape));
    assert!(app.pick_menu.is_none(), "Esc closes the menu");
}

#[test]
fn the_profile_menu_shows_the_models_and_reaches_the_settings() {
    let mut app = app();
    let _id = quiet_tab(&mut app);
    assert_eq!(app.ai.store.active, "ollama");
    let _ = app.update(Message::AiPickMenu(Some(crate::app::AiPick::Profile)));
    {
        let mut ui = simulator(ui::view(&app));
        // Each profile stands next to its model, so two of a name stay apart.
        for t in ["Claude", "claude-sonnet-5-5", "OpenAI", "gpt-5", "Ollama (로컬)", "llama3.1", "AI 설정"] {
            ui.find(t).unwrap_or_else(|_| panic!("{t} missing"));
        }
    }
    let _ = app.update(Message::AiProfile("claude".into()));
    assert!(app.pick_menu.is_none(), "picking closes the menu");
    assert_eq!(app.ai.store.active, "claude");
}

#[test]
fn the_dropdowns_look() {
    // To look at (COSHELL_SNAPSHOT_DIR): the status bar's menus, open over it.
    let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") else { return };
    let mut app = app();
    let id = quiet_tab(&mut app);
    // Full allow on: the chip and its row wear the warning colour.
    let _ = app.update(Message::AiMode(id, Agent::Full));
    let _ = app.update(Message::FullAllowConfirm);
    let _ = app.update(Message::AiPickMenu(Some(crate::app::AiPick::Mode)));
    let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("pick-mode-menu"));
    let _ = app.update(Message::AiPickMenu(Some(crate::app::AiPick::Profile)));
    let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("pick-profile-menu"));
}

#[test]
fn the_stream_looks() {
    // To look at (COSHELL_SNAPSHOT_DIR): the conversation among the terminal's blocks, the
    // welcome, full allow on, and its confirmation.
    use crate::blocks::Source;
    let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") else { return };
    let shot = |app: &CoShell, name: &str| {
        let _ = simulator(ui::view(app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join(name));
    };
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ");
    let _ = app.update(Message::AskToggle);
    shot(&app, "stream-welcome");
    feed(&app, id, b"git status\r\nOn branch main\r\nnothing to commit, working tree clean\r\nme@host:~ $ du -sh target vendor\r\n1.2G\ttarget\r\n310M\tvendor\r\nme@host:~ $ ");
    let tab = tab_mut(&mut app, id);
    tab.push_meta("git status", Source::User);
    tab.chat.turns.push(Turn { anchor: 1, ..turn(Role::User, "용량 큰 폴더 찾아줘") });
    let seq = tab.push_meta("du -sh target vendor", Source::Ai);
    tab.chat.turns.push(Turn {
        anchor: 1,
        execs: vec![Exec { cmd: "du -sh target vendor".into(), state: ExecState::Done { output: "1.2G\ttarget\n310M\tvendor".into(), secrets: 0 }, sent: true, open: false, manual: false, seq: Some(seq) }],
        ..turn(Role::Assistant, "큰 폴더부터 볼게요.\n```bash\ndu -sh target vendor\n```")
    });
    tab.chat.turns.push(Turn { anchor: 2, ..turn(Role::Assistant, "`target`이 **1.2G**로 가장 큽니다. 빌드 캐시라 지워도 다시 만들어져요.\n```bash\ncargo clean\n```\n통째로 지우려면:\n```bash\nrm -rf target\n```") });
    shot(&app, "stream-talk");
    let _ = app.update(Message::AskCancel);
    shot(&app, "stream-dock-closed");
    let _ = app.update(Message::AskToggle);
    let _ = app.update(Message::AiMode(id, Agent::Full));
    shot(&app, "stream-full-confirm");
    let _ = app.update(Message::FullAllowConfirm);
    tab_mut(&mut app, id).chat.working = Some(iced::Task::<Message>::none().abortable().1);
    shot(&app, "stream-full-working");
}

#[test]
fn a_question_being_typed_keeps_the_dock_when_a_command_starts() {
    let mut app = app();
    app.settings.ai_auto = true;
    let (id, _) = recording_tab(&mut app);
    let _ = app.update(Message::AskToggle);
    let _ = app.update(Message::AskInput("#그리고 용량도".into()));
    let focus = app.term_focus;
    reply(&mut app, id, "목록 보여줘", "```bash\nls -al\n```\n");
    assert!(chat_of(&app, id).running_exec());
    simulator(ui::view(&app)).find("질문").expect("still the question dock: the rest of the sentence is not for the shell");
    assert_eq!(app.term_focus, focus, "the keyboard stays where it was");
}

#[test]
fn the_assistant_working_in_another_tab_leaves_the_keyboard_alone() {
    let mut app = app();
    app.settings.ai_auto = true;
    let (busy, _) = recording_tab(&mut app);
    let front = quiet_tab(&mut app);
    assert_eq!(app.active, Some(front));
    let focus = app.term_focus;
    reply(&mut app, busy, "목록 보여줘", "```bash\nls -al\n```\n");
    assert!(chat_of(&app, busy).running_exec());
    let Message::AgentDone(_, r) = ran("alpha.txt\n", 0) else { unreachable!() };
    let _ = app.update(Message::AgentDone(busy, r));
    assert_eq!(app.term_focus, focus, "nothing in the tab in front loses its focus");
    // In the tab in front, but under a dialog: the dialog keeps the keyboard.
    let _ = app.update(Message::Activate(busy));
    let _ = app.update(Message::AiNewChat(busy));
    let _ = app.update(Message::AskCancel);
    app.about = true;
    let focus = app.term_focus;
    reply(&mut app, busy, "목록 보여줘", "```bash\nls -al\n```\n");
    assert_eq!(app.term_focus, focus);
}

#[test]
fn closing_the_tab_takes_its_full_allow_question_with_it() {
    let mut app = app();
    let a = quiet_tab(&mut app);
    let b = quiet_tab(&mut app);
    let _ = app.update(Message::AiMode(a, Agent::Full));
    let _ = app.update(Message::CloseConfirmed(a));
    assert!(app.full_confirm.is_none());
    let tab = app.tabs.iter().find(|t| t.id == b).unwrap();
    assert!(app.terminal_active(tab), "no unseen dialog holds the keyboard");
}

#[test]
fn a_server_marked_production_keeps_full_allow() {
    let mut app = app();
    app.settings.ai_auto = true;
    let id = quiet_tab(&mut app);
    tab_mut(&mut app, id).full_allow = true;
    tab_mut(&mut app, id).env = Env::Prod;
    app.settings.statusbar_open = false;
    tab_mut(&mut app, id).chat.turns.push(turn(Role::Assistant, ""));
    tab_mut(&mut app, id).chat.working = Some(iced::Task::<Message>::none().abortable().1);
    simulator(ui::view(&app)).find(iced::widget::Id::new("full-allow-warning")).expect("the warning while it works");
    let tab = app.tabs.iter().find(|t| t.id == id).unwrap();
    assert_eq!(app.agent_mode(tab), Agent::Full);
}

#[tokio::test]
async fn clearing_the_terminal_takes_earlier_talk_off_the_screen() {
    let mut app = app();
    let id = block_tab(&mut app, b"me@host:~ $ ");
    let tab = tab_mut(&mut app, id);
    tab.push_meta("ls", crate::blocks::Source::User);
    tab.chat.turns.push(Turn { anchor: 1, ..turn(Role::User, "이전 질문") });
    tab.chat.turns.push(Turn { anchor: 1, ..turn(Role::Assistant, "이전 답변이에요.") });
    simulator(ui::view(&app)).find("이전 답변이에요.").expect("shown until the clearing");
    let _ = app.update(Message::TermClear);
    let tab = tab_mut(&mut app, id);
    let anchor = tab.next_seq;
    tab.chat.turns.push(Turn { anchor, ..turn(Role::User, "새 질문") });
    let mut ui = simulator(ui::view(&app));
    assert!(ui.find("이전 답변이에요.").is_err(), "cleared with the terminal");
    ui.find("새 질문").expect("what is asked afterwards shows");
}

#[test]
fn a_shell_started_again_starts_without_full_allow() {
    let mut app = app();
    let id = app.open_local();
    let tab = tab_mut(&mut app, id);
    tab.full_allow = true;
    tab.exited = true;
    let _ = app.update(Message::Retry(id));
    assert!(!tab_mut(&mut app, id).full_allow);
}

#[test]
fn a_command_whose_echo_is_lost_stops_being_watched_once_the_prompt_is_back() {
    use coshell_term::{GridSize, Session, Transport};
    struct Sink;
    impl Transport for Sink {
        fn write(&self, _: &[u8]) {}
        fn resize(&self, _: GridSize) {}
    }
    // The command cleared the screen: its echo is nowhere, the prompt is back.
    let screen = b"hwr@pi:~ $ ";
    let s = Session::new(std::sync::Arc::new(Sink), Box::new(std::io::Cursor::new(&screen[..])), GridSize::DEFAULT);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let started = std::time::Instant::now();
    let (run, waited) = rt.block_on(async {
        let run = crate::app::watch_screen(s.term().clone(), "hwr@pi:~ $".into(), "clear".into(), std::time::Duration::from_secs(120)).await;
        (run, started.elapsed())
    });
    assert!(run.is_err());
    assert!(waited < std::time::Duration::from_secs(10), "not the whole two minutes: {waited:?}");
}

#[test]
fn load_figures_are_in_the_status_bar_not_on_a_sidebar_card() {
    let mut app = app();
    let id = quiet_tab(&mut app);
    tab_mut(&mut app, id).stats = Some(crate::metrics::Stats { cpu: 21, mem: 71, disk: 93, disk_mount: "/var".into(), os: None, latency_ms: None });
    {
        let mut ui = simulator(ui::view(&app));
        for t in ["CPU", "21%", "MEM", "71%", "DISK /var", "93%"] {
            ui.find(t).unwrap_or_else(|_| panic!("{t} in the status bar"));
        }
        assert!(ui.find("LIVE").is_err(), "the sidebar card is gone");
    }
    // The status bar does not depend on the sidebar.
    app.settings.sidebar_open = false;
    simulator(ui::view(&app)).find("21%").expect("still there with the sidebar closed");
    // No reading yet: nothing to show, no dashes.
    tab_mut(&mut app, id).stats = None;
    assert!(simulator(ui::view(&app)).find("CPU").is_err());
}

#[test]
fn servers_not_connected_are_a_quiet_compact_list() {
    let mut store = HostStore::default();
    for (alias, name, ip) in [("web", "웹 서버", "140.238.4.251"), ("console", "콘솔", "146.56.155.209"), ("jump", "개발계 점프서버", "49.50.138.83")] {
        store.upsert(None, HostDef { alias: alias.into(), name: Some(name.into()), hostname: Some(ip.into()), env: Env::Prod, ..HostDef::default() });
    }
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    app.open_local();
    let mut ui = simulator(ui::view(&app));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("servers-idle"));
    }
    let (a, b) = (ui.find("웹 서버").expect("first").bounds().y, ui.find("콘솔").expect("second").bounds().y);
    assert!(b - a <= 44.0, "rows sit close together: {}", b - a);
    // Nothing connected: no action shows until a row is pointed at.
    assert!(ui.find(iced::widget::Id::new(crate::ui_sidebar::HOST_ACTION)).is_err());
    drop(ui);
    let _ = app.update(Message::HostHover("web".into(), true));
    simulator(ui::view(&app)).find(iced::widget::Id::new(crate::ui_sidebar::HOST_ACTION)).expect("pointed at: its connect button");
}

#[test]
fn a_server_coming_up_in_front_shows_its_files() {
    use crate::app::SidebarTab;
    let mut app = app();
    let back = app.open_fake_ssh("db-01", &["ops@db-01"], &[]);
    let front = app.open_fake_ssh("web-01", &["ops@web-01"], &[]);
    assert_eq!((app.active, app.sidebar_tab), (Some(front), SidebarTab::Servers));
    // One in the background: the panel stays where the user is.
    app.connected(back);
    assert_eq!(app.sidebar_tab, SidebarTab::Servers);
    // The one in front: its files.
    app.connected(front);
    assert_eq!(app.sidebar_tab, SidebarTab::Files);
    // A closed sidebar stays closed; it opens on the files.
    app.sidebar_tab = SidebarTab::Servers;
    app.settings.sidebar_open = false;
    app.connected(front);
    assert!(!app.settings.sidebar_open);
    assert_eq!(app.sidebar_tab, SidebarTab::Files);
}

#[test]
fn the_dock_has_no_snippets_and_old_snippet_settings_still_load() {
    let mut app = app();
    app.open_local();
    assert!(simulator(ui::view(&app)).find("스니펫").is_err(), "no snippets button or panel");
    let dir = std::env::temp_dir().join(format!("coshell-snippets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    std::fs::write(&path, "ai_auto = true\n[[snippets]]\ntitle = \"disk\"\ncmd = \"df -h\"\n").unwrap();
    let loaded = crate::settings::Settings::load(&path).expect("saved snippets are ignored, not an error");
    assert!(loaded.ai_auto);
    // Saved again, the file no longer carries them.
    loaded.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!text.contains("snippets"), "{text}");
}

/// A fake SSH tab that is connected (its terminal fed by tests), on `os`.
fn live_ssh(app: &mut CoShell, name: &str, os: &str) -> crate::app::TabId {
    use coshell_term::{GridSize, Session, Transport};
    struct Sink;
    impl Transport for Sink {
        fn write(&self, _: &[u8]) {}
        fn resize(&self, _: GridSize) {}
    }
    let id = app.open_fake_ssh(name, &[&format!("ops@{name}")], &[]);
    let tab = tab_mut(app, id);
    tab.phase = Phase::Live(Session::new(Arc::new(Sink), Box::new(std::io::Cursor::new(Vec::new())), GridSize::DEFAULT));
    tab.stats = Some(crate::metrics::Stats { os: Some(os.into()), ..Default::default() });
    id
}

#[test]
fn the_side_panel_turns_between_the_servers_and_the_files_of_the_one_in_front() {
    use crate::app::SidebarTab;
    let mut app = app();
    let _local = app.open_local();
    assert!(simulator(ui::view(&app)).find("파일").is_err(), "a local shell has no files to browse");
    let web = live_ssh(&mut app, "web-01", "Ubuntu 22.04 LTS");
    let _ = app.update(Message::Activate(web));
    let mut ui = simulator(ui::view(&app));
    ui.click("파일").expect("a server in front: its files are one press away");
    let msgs: Vec<Message> = ui.into_messages().collect();
    for m in msgs {
        let _ = app.update(m);
    }
    assert_eq!((app.active, app.sidebar_tab), (Some(web), SidebarTab::Files));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("side-files"));
    }
}

#[test]
fn files_give_way_to_the_servers_when_no_connected_server_is_in_front() {
    use crate::app::SidebarTab;
    let mut app = app();
    let local = app.open_local();
    let web = live_ssh(&mut app, "web-01", "Ubuntu 22.04 LTS");
    let _ = app.update(Message::Activate(web));
    let _ = app.update(Message::SidebarTab(SidebarTab::Files));
    assert_eq!(app.sidebar_tab, SidebarTab::Files);
    // A local shell in front: no files to show.
    let _ = app.update(Message::Activate(local));
    assert_eq!(app.sidebar_tab, SidebarTab::Servers);
    // The server's session ends while its files show: the same.
    let _ = app.update(Message::Activate(web));
    let _ = app.update(Message::SidebarTab(SidebarTab::Files));
    tab_mut(&mut app, web).exited = true;
    let _ = app.update(Message::Tick);
    assert_eq!(app.sidebar_tab, SidebarTab::Servers);
}

#[test]
fn server_groups_are_widgets_and_connected_servers_show_their_load_as_rings() {
    let mut store = HostStore::default();
    store.upsert(None, HostDef { alias: "web".into(), name: Some("웹 서버".into()), hostname: Some("140.238.4.251".into()), env: Env::Prod, ..HostDef::default() });
    store.upsert(None, HostDef { alias: "console".into(), name: Some("콘솔".into()), hostname: Some("146.56.155.209".into()), env: Env::Prod, ..HostDef::default() });
    store.upsert(None, HostDef { alias: "dev".into(), name: Some("개발계 테스트서버".into()), hostname: Some("10.240.194.7".into()), env: Env::Dev, ..HostDef::default() });
    let mut app = app_with("", store, None, ai_with("ollama", &[]));
    let local = app.open_local();
    let id = live_ssh(&mut app, "console", "Ubuntu 22.04 LTS");
    let tab = tab_mut(&mut app, id);
    tab.alias = Some("console".into());
    tab.stats = Some(crate::metrics::Stats { cpu: 12, mem: 39, disk: 50, os: Some("Ubuntu 22.04 LTS".into()), latency_ms: Some(18), ..Default::default() });
    let _ = app.update(Message::Activate(local));
    let mut ui = simulator(ui::view(&app));
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("servers-widget"));
    }
    let side = app.settings.sidebar_width;
    for t in ["12%", "39%"] {
        let at = ui.find(t).unwrap_or_else(|_| panic!("{t} on the server's row")).bounds();
        assert!(at.x < side, "{t} is in the server list, not only the status bar");
    }
    ui.find(iced::widget::Id::from(crate::ui_sidebar::group_id("운영"))).expect("a group is one widget");
}

#[test]
fn the_model_is_told_what_it_said_before() {
    let mut chat = crate::ai::Chat::default();
    chat.turns.push(turn(Role::User, "디스크 봐줘"));
    // As a streamed reply is stored: its text grows, nothing is ever put in `sent`.
    chat.turns.push(Turn { sent: String::new(), ..turn(Role::Assistant, "`/var`가 91%예요.") });
    chat.turns.push(turn(Role::User, "어디가 커?"));
    let req = crate::ai::Ai::request(&chat, "local", crate::assist::Agent::Manual);
    let said: Vec<&str> = req.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(said, ["디스크 봐줘", "`/var`가 91%예요.", "어디가 커?"]);
}

#[test]
fn a_loaded_model_list_takes_the_place_of_the_typed_id() {
    let mut app = app_with("", HostStore::default(), None, ai_with("claude", &[]));
    let _ = app.update(Message::AiSettingsOpen);
    let _ = app.update(Message::AiSettingsSelect(0));
    let _ = app.update(Message::AiSettingsModel("my-proxy-model".into()));
    let long = "anthropic/claude-sonnet-with-a-very-long-dated-name-20261201";
    let _ = app.update(Message::AiModels(false, Ok(vec!["claude-sonnet-5-6".into(), long.into()])));
    let snap = |ui: &mut iced_test::Simulator<'_, Message>, name: &str| {
        if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
            let _ = ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join(name));
        }
    };

    // One control, as wide as the row leaves it, whatever the ids' lengths; an id that is
    // not in the list is still shown and kept.
    let msgs: Vec<Message> = {
        let mut ui = simulator(ui::view(&app));
        let picker = ui.find(iced::widget::Id::new(crate::ui_ai::MODEL_PICKER)).expect("drop-down").bounds();
        let load = ui.find("목록 불러오기").expect("load button").bounds();
        assert!(picker.width > 150.0 && picker.x + picker.width <= load.x, "{picker:?} {load:?}");
        assert!(ui.find(iced::widget::Id::new(crate::ui_ai::MODEL_FIELD)).is_err(), "no field squeezed beside it");
        snap(&mut ui, "ai-models-picker");
        ui.click(iced::widget::Id::new(crate::ui_ai::MODEL_PICKER)).expect("opens");
        snap(&mut ui, "ai-models-open");
        // The menu opens upwards here: typing by hand, the id in use, the two of the list.
        let first = iced::Point::new(picker.center_x(), picker.y - 3.5 * picker.height);
        ui.point_at(first);
        let _ = ui.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved { position: first })]);
        let _ = ui.simulate(iced_test::simulator::click());
        ui.into_messages().collect()
    };
    assert_eq!(app.ai.settings.as_ref().unwrap().profile().model, "my-proxy-model");
    assert!(msgs.iter().any(|m| matches!(m, Message::AiSettingsTypeModel)), "{msgs:?}");

    let _ = app.update(Message::AiSettingsModel(long.into()));
    snap(&mut simulator(ui::view(&app)), "ai-models-long");
    let _ = app.update(Message::AiSettingsModel("my-proxy-model".into()));

    // Typing it by hand brings the field back, with the id as it was.
    for m in msgs {
        let _ = app.update(m);
    }
    let mut ui = simulator(ui::view(&app));
    assert!(ui.find(iced::widget::Id::new(crate::ui_ai::MODEL_FIELD)).is_ok());
    assert!(ui.find(iced::widget::Id::new(crate::ui_ai::MODEL_PICKER)).is_err());
    assert_eq!(app.ai.settings.as_ref().unwrap().profile().model, "my-proxy-model");
    snap(&mut ui, "ai-models-field");
}

/// Two sessions behind the server page: a local shell and a connected server that is on the list.
fn behind_the_server_page() -> (CoShell, crate::app::TabId, crate::app::TabId) {
    let mut store = HostStore::default();
    for (alias, name, env) in [("web", "웹 서버", Env::Prod), ("db", "주 DB", Env::Stage)] {
        store.upsert(None, HostDef { alias: alias.into(), name: Some(name.into()), hostname: Some(format!("{alias}.example.com")), user: Some("ops".into()), env, ..HostDef::default() });
    }
    // With somewhere to look host keys up, so a connection can start (nothing runs it here).
    let mut app = CoShell::with_parts("/nonexistent".into(), String::new(), store, None, ai_with("ollama", &[]), "me".into(), Some("/nonexistent/known_hosts".into()), Arc::new(MemSecrets::default()));
    let local = app.open_local();
    let web = live_ssh(&mut app, "웹 서버", "Ubuntu 22.04 LTS");
    tab_mut(&mut app, web).alias = Some("web".into());
    let _ = app.update(Message::Activate(web));
    let _ = app.update(Message::HostView);
    assert!(app.host_view);
    (app, local, web)
}

#[test]
fn every_way_to_a_session_leaves_the_server_page() {
    use crate::app::{PaletteItem, Shortcut};
    type Way = (&'static str, fn(crate::app::TabId) -> Message);
    let ways: [Way; 8] = [
        ("its tab, its line in the side panel, its card", Message::Activate),
        ("⌘1", |_| Message::Shortcut(Shortcut::Nth(0))),
        ("⌘⇧]", |_| Message::Shortcut(Shortcut::TabStep(1))),
        ("⌘L", |_| Message::Shortcut(Shortcut::Ask)),
        ("⌘W puts the page away, not the session under it", |_| Message::Shortcut(Shortcut::CloseTab)),
        ("a palette command about the session", |_| Message::PalettePick(PaletteItem::NewChat)),
        ("the tunnels", |_| Message::TunnelPanel),
        ("an address typed in the palette", |_| Message::PalettePick(PaletteItem::Direct("ops@10.0.0.1".into()))),
    ];
    for (way, msg) in ways {
        let (mut app, _, web) = behind_the_server_page();
        let _ = app.update(msg(web));
        assert!(!app.host_view, "{way}");
        assert!(app.tabs.iter().any(|t| t.id == web) && app.close_confirm.is_none(), "{way}: the session is still there");
    }
}

#[test]
fn the_server_page_shows_the_way_back() {
    let press = |app: &mut CoShell, name: &'static str| {
        let mut ui = simulator(ui::view(app));
        ui.click(name).unwrap_or_else(|_| panic!("{name} on the page"));
        let msgs: Vec<Message> = ui.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
    };
    let (mut app, _, web) = behind_the_server_page();
    press(&mut app, "터미널로 돌아가기");
    assert!(!app.host_view && app.active == Some(web));
    // A session's line in the side panel; pressing it twice does not start a rename.
    let _ = app.update(Message::HostView);
    press(&mut app, "zsh");
    assert!(!app.host_view && app.active != Some(web));
    let _ = app.update(Message::Activate(app.active.unwrap()));
    assert!(app.rename.is_none());
    // No session: nowhere to go back to.
    simulator(ui::view(&app_with("", HostStore::default(), None, ai_with("ollama", &[])))).find("터미널로 돌아가기").expect_err("no session");
}

#[test]
fn a_card_of_a_server_on_its_way_or_failed_leads_to_its_session() {
    let (mut app, _, web) = behind_the_server_page();
    for phase in [Phase::Connecting, Phase::Failed("no route".into())] {
        tab_mut(&mut app, web).phase = phase;
        let _ = app.update(Message::HostView);
        app.host_view = true;
        let mut ui = simulator(ui::view(&app));
        ui.click("ops@web.example.com").expect("its card");
        let msgs: Vec<Message> = ui.into_messages().collect();
        assert!(msgs.iter().any(|m| matches!(m, Message::Activate(t) if *t == web)), "{msgs:?}");
    }
}

#[test]
fn the_server_page_over_sessions_looks() {
    let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") else { return };
    let (app, ..) = behind_the_server_page();
    let _ = simulator(ui::view(&app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join("server-page-over-sessions"));
}

#[test]
fn the_only_tab_can_be_closed_too() {
    let mut app = app();
    let id = app.open_local();
    let mut ui = simulator(ui::view(&app));
    ui.click(iced::widget::Id::new(ui::TAB_CLOSE)).expect("its close button");
    let msgs: Vec<Message> = ui.into_messages().collect();
    assert!(msgs.iter().any(|m| matches!(m, Message::Close(t) if *t == id)), "{msgs:?}");
    for m in msgs {
        let _ = app.update(m);
    }
    assert!(app.tabs.is_empty());
    // The server page takes over, under the name its line in the side panel has.
    simulator(ui::view(&app)).find("서버 관리").expect("the server page");
}

// ---------------------------------------------------------------- backup

/// Two keys imported on "the other computer", one of them with a passphrase, and one in ~/.ssh.
fn backup_source(home: &Path) -> crate::backup::Source {
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), TEST_KEY).unwrap();
    let dir = home.join(".config/coshell/keys");
    crate::keys::save(&dir, "work", TEST_KEY, Some("ssh-ed25519 AAAA"), "배포용").unwrap();
    crate::keys::save(&dir, "locked", TEST_KEY_ENCRYPTED, None, "").unwrap();
    let host = |alias: &str, key: String| HostDef { alias: alias.into(), hostname: Some("h".into()), identity_file: Some(key), ..HostDef::default() };
    crate::backup::Source {
        settings: Default::default(),
        hosts: vec![
            host("tilde", "~/.config/coshell/keys/work".into()),
            host("absolute", dir.join("work").display().to_string()),
            host("own", "~/.ssh/id_ed25519".into()),
        ],
        ai: ProfileStore::default(),
        accounts: vec!["web@h:22".into(), "db@h:22".into(), "nothing@saved:22".into()],
        api_ids: vec!["claude".into(), "openai".into()],
        keys: crate::keys::discover(home, Some(&dir)),
        home: home.into(),
    }
}

fn backup_passwords(home: &Path) -> MemSecrets {
    let s = MemSecrets::default();
    s.set("web@h:22", "web-pw").unwrap();
    s.set("db@h:22", "db-pw").unwrap();
    s.set(&crate::conn::passphrase_key(&home.join(".config/coshell/keys/locked")), "pw").unwrap();
    s
}

#[test]
fn collect_reads_saved_secrets_and_managed_keys_only() {
    let home = tempfile::tempdir().unwrap();
    let source = backup_source(home.path());
    let api = MemSecrets::default();
    api.set("openai", "sk-1").unwrap();
    let p = crate::backup::collect(&source, &backup_passwords(home.path()), &api).unwrap().0;
    let ids = |v: &[crate::backup::Secret]| v.iter().map(|s| (s.id.clone(), s.value.to_string())).collect::<Vec<_>>();
    assert_eq!(ids(&p.passwords), [("web@h:22".to_string(), "web-pw".to_string()), ("db@h:22".into(), "db-pw".into())]);
    // Only what the keychain holds: a profile with no key saved (or one from the environment) is left out.
    assert_eq!(ids(&p.api_keys), [("openai".to_string(), "sk-1".to_string())]);
    let keys: Vec<_> = p.keys.iter().map(|k| (k.name.as_str(), k.path.as_str(), k.passphrase.as_ref().map(|s| s.as_str()), k.note.as_deref())).collect();
    assert_eq!(keys, [("locked", "~/.config/coshell/keys/locked", Some("pw"), None), ("work", "~/.config/coshell/keys/work", None, Some("배포용"))]);
    assert_eq!(p.keys[1].private.as_str(), TEST_KEY);
    assert_eq!(p.keys[1].public.as_deref(), Some("ssh-ed25519 AAAA"));
    let paths: Vec<_> = p.hosts.iter().map(|h| h.identity_file.as_deref().unwrap()).collect();
    assert_eq!(paths, ["~/.config/coshell/keys/work", "~/.config/coshell/keys/work", "~/.ssh/id_ed25519"]);
}

#[test]
fn collect_fails_when_a_key_cannot_be_read() {
    let home = tempfile::tempdir().unwrap();
    let source = backup_source(home.path());
    std::fs::remove_file(home.path().join(".config/coshell/keys/locked")).unwrap();
    let e = crate::backup::collect(&source, &MemSecrets::default(), &MemSecrets::default()).unwrap_err();
    assert!(e.contains("locked"), "{e}");
}

#[test]
fn restore_moves_keys_to_this_computers_folder() {
    let (there, here) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut p = crate::backup::collect(&backup_source(there.path()), &backup_passwords(there.path()), &MemSecrets::default()).unwrap().0;
    // This computer keeps its settings elsewhere, and has an older key of the same name.
    let dir = here.path().join("conf/keys");
    crate::keys::save(&dir, "locked", TEST_KEY, Some("old public half"), "old note").unwrap();
    let (passwords, api) = (MemSecrets::default(), MemSecrets::default());
    let failed = crate::backup::restore_secrets(&mut p, &[], &dir, here.path(), &passwords, &api);
    assert_eq!(failed, Vec::<String>::new());
    assert_eq!(std::fs::read_to_string(dir.join("work")).unwrap(), TEST_KEY);
    assert_eq!(std::fs::read_to_string(dir.join("work.note")).unwrap(), "배포용");
    assert_eq!(std::fs::read_to_string(dir.join("locked")).unwrap(), TEST_KEY_ENCRYPTED);
    assert!(!dir.join("locked.note").exists(), "the old key's side files go with it");
    #[cfg(unix)]
    for k in ["work", "locked"] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join(k)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let paths: Vec<_> = p.hosts.iter().map(|h| h.identity_file.as_deref().unwrap()).collect();
    assert_eq!(paths, ["~/conf/keys/work", "~/conf/keys/work", "~/.ssh/id_ed25519"]);
    assert_eq!(
        saved(&passwords),
        [("db@h:22".to_string(), "db-pw".to_string()), (crate::conn::passphrase_key(&dir.join("locked")), "pw".into()), ("web@h:22".into(), "web-pw".into())]
    );
}

#[test]
fn restore_reports_failures_and_goes_on() {
    /// A keychain that will not take one of the items.
    struct Refuses(MemSecrets, &'static str);
    impl SecretStore for Refuses {
        fn get(&self, id: &str) -> Option<Zeroizing<String>> {
            self.0.get(id)
        }
        fn set(&self, id: &str, secret: &str) -> Result<(), String> {
            if id == self.1 { Err("denied".into()) } else { self.0.set(id, secret) }
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.0.delete(id)
        }
    }
    let home = tempfile::tempdir().unwrap();
    let mut p = crate::backup::collect(&backup_source(home.path()), &backup_passwords(home.path()), &MemSecrets::default()).unwrap().0;
    let passwords = Refuses(MemSecrets::default(), "web@h:22");
    let failed = crate::backup::restore_secrets(&mut p, &[], &home.path().join("keys"), home.path(), &passwords, &MemSecrets::default());
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].contains("web@h:22") && !failed[0].contains("web-pw"), "{failed:?}");
    assert!(passwords.get("db@h:22").is_some());
}

fn plain_host(alias: &str, address: &str, env: Env) -> HostDef {
    HostDef { alias: alias.into(), hostname: Some(address.into()), env, ..HostDef::default() }
}

/// An app whose files are in `dir`, with `web` and `mine` on its server list.
fn app_to_restore(dir: &Path, passwords: Arc<MemSecrets>) -> CoShell {
    let hosts = HostStore { hosts: vec![plain_host("web", "10.0.0.1", Env::None), plain_host("mine", "10.0.0.2", Env::None)] };
    let mut app = app_with_secrets("", hosts, Some(dir.join("hosts.toml")), Ai::new(store("ollama"), Some(dir.join("ai.toml")), Arc::new(MemSecrets::default())), passwords);
    app.settings_path = Some(dir.join("settings.toml"));
    let _ = app.update(Message::NoticeDismiss);
    app
}

fn backup_payload() -> crate::backup::Payload {
    crate::backup::Payload {
        settings: crate::settings::Settings { font_size: 17.0, ..Default::default() },
        hosts: vec![plain_host("web", "203.0.113.7", Env::Prod), plain_host("db", "203.0.113.8", Env::Dev)],
        ai: store("claude"),
        passwords: vec![crate::backup::Secret { id: "me@203.0.113.7:22".into(), value: Zeroizing::new("s3cret-pw".into()) }],
        api_keys: Vec::new(),
        keys: Vec::new(),
    }
}

/// Settings › Backup, up to the page that says what will change.
fn confirm_restore(app: &mut CoShell) {
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::SettingsTab(crate::app::SettingsTab::Backup));
    let _ = app.update(Message::BackupPicked(app.backup_seq, Some("/tmp/a.coshell-backup".into())));
    let _ = app.update(Message::BackupPassword("correct horse".into()));
    let _ = app.update(Message::BackupOpen);
    let _ = app.update(Message::BackupOpened(app.backup_seq, Ok(Arc::new(backup_payload()))));
}

fn shoot(app: &CoShell, name: &str) {
    if let Ok(dir) = std::env::var("COSHELL_SNAPSHOT_DIR") {
        let _ = simulator(ui::view(app)).snapshot(&iced::Theme::Dark).unwrap().matches_image(Path::new(&dir).join(name));
    }
}

#[test]
fn backup_page_checks_the_password_before_saving() {
    use crate::app::BackupPage;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    let _ = app.update(Message::SettingsOpen);
    {
        let mut ui = simulator(ui::view(&app));
        ui.click("동기화 · 백업").expect("listed among the settings pages");
        for m in ui.into_messages() {
            let _ = app.update(m);
        }
    }
    shoot(&app, "backup");
    let mut ui = simulator(ui::view(&app));
    ui.find("백업 복구").expect("restore");
    ui.click("백업 만들기").expect("make one");
    for m in ui.into_messages() {
        let _ = app.update(m);
    }
    let problem = |app: &CoShell| match &app.backup {
        BackupPage::Make { error, busy, .. } => (error.clone(), *busy),
        _ => panic!("on the password form"),
    };
    let _ = app.update(Message::BackupPassword("1234567".into()));
    let _ = app.update(Message::BackupAgain("1234567".into()));
    let _ = app.update(Message::BackupSave);
    assert_eq!(problem(&app), (Some("암호는 8자 이상으로 정하세요".into()), false));
    let _ = app.update(Message::BackupPassword("correct horse".into()));
    let _ = app.update(Message::BackupAgain("correct hose".into()));
    let _ = app.update(Message::BackupSave);
    assert_eq!(problem(&app), (Some("암호가 서로 다릅니다".into()), false));
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("암호가 서로 다릅니다").expect("said on the page");
        assert!(ui.find("correct horse").is_err(), "typed out of sight");
    }
    shoot(&app, "backup-make");
    let _ = app.update(Message::BackupAgain("correct horse".into()));
    let _ = app.update(Message::BackupSave);
    assert_eq!(problem(&app), (None, true));

    // No place chosen: still here, nothing typed is lost.
    let _ = app.update(Message::BackupSaved(app.backup_seq, Ok(None)));
    assert!(matches!(&app.backup, BackupPage::Make { password, busy: false, .. } if password.as_str() == "correct horse"));
    // Closing the settings forgets it.
    let _ = app.update(Message::SettingsClose);
    assert!(matches!(app.backup, BackupPage::Idle));
}

#[test]
fn restore_shows_what_changes_then_applies_it() {
    use crate::settings::Settings;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    app.settings.sidebar_width = 300.0;
    confirm_restore(&mut app);
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("이 컴퓨터의 서버 1개가 백업 내용으로 바뀝니다: web").expect("which server changes");
        assert!(ui.find("s3cret-pw").is_err());
    }
    shoot(&app, "backup-confirm");
    let _ = app.update(Message::BackupApply);
    let _ = app.update(Message::BackupApplied(app.backup_seq, Ok((Arc::new(backup_payload()), Vec::new()))));

    let want = [plain_host("web", "203.0.113.7", Env::Prod), plain_host("mine", "10.0.0.2", Env::None), plain_host("db", "203.0.113.8", Env::Dev)];
    assert_eq!(app.host_store.hosts, want);
    assert_eq!(HostStore::load(&dir.path().join("hosts.toml")).unwrap().hosts, want);
    assert!(app.hosts.iter().any(|h| h.alias == "db"), "listed at once");
    assert_eq!((app.settings.font_size, app.settings.sidebar_width), (17.0, 300.0));
    assert_eq!(Settings::load(&dir.path().join("settings.toml")).unwrap(), app.settings);
    assert_eq!(app.ai.active().id, "claude");
    assert_eq!(ProfileStore::load(&dir.path().join("ai.toml")).unwrap().active, "claude");
    assert!(app.settings_draft.is_none(), "an old draft must not be saved over it");
    assert!(app.notice.is_some());
}

#[test]
fn restore_says_what_it_could_not_store() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    confirm_restore(&mut app);
    let _ = app.update(Message::BackupApplied(app.backup_seq, Ok((Arc::new(backup_payload()), vec!["키체인 me@h:22: denied".into()]))));
    assert!(app.notice.as_deref().is_some_and(|n| n.contains("키체인 me@h:22: denied")), "{:?}", app.notice);
}

#[test]
fn restore_marks_open_tabs_as_production() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    // Opened under a name the server no longer has.
    (tab.alias, tab.name) = (Some("web".into()), "옛 이름".into());
    confirm_restore(&mut app);
    let _ = app.update(Message::BackupApplied(app.backup_seq, Ok((Arc::new(backup_payload()), Vec::new()))));
    let tab = app.tabs.iter().find(|t| t.id == id).expect("still open");
    assert_eq!(tab.env, Env::Prod);
    assert!(matches!(tab.phase, Phase::Live(_)));
}

#[test]
fn late_results_do_not_touch_a_new_page() {
    use crate::app::BackupPage;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::BackupPicked(app.backup_seq, Some("/tmp/a.coshell-backup".into())));
    let _ = app.update(Message::BackupPassword("correct horse".into()));
    let _ = app.update(Message::BackupOpen);
    let asked = app.backup_seq;
    let _ = app.update(Message::SettingsClose);
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::BackupOpened(asked, Ok(Arc::new(backup_payload()))));
    assert!(matches!(app.backup, BackupPage::Idle));
    let _ = app.update(Message::BackupPicked(asked, Some("/tmp/b.coshell-backup".into())));
    assert!(matches!(app.backup, BackupPage::Idle));
    // Another file being opened when the first one's contents arrive.
    let _ = app.update(Message::BackupPicked(app.backup_seq, Some("/tmp/c.coshell-backup".into())));
    let _ = app.update(Message::BackupPassword("another one".into()));
    let _ = app.update(Message::BackupOpen);
    let _ = app.update(Message::BackupOpened(asked, Ok(Arc::new(backup_payload()))));
    assert!(matches!(&app.backup, BackupPage::Open { file, busy: true, .. } if file.ends_with("c.coshell-backup")));
    assert_eq!(app.host_store.hosts.len(), 2);
}

#[test]
fn failed_restore_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    let (hosts, settings) = (app.host_store.clone(), app.settings.clone());
    confirm_restore(&mut app);
    let _ = app.update(Message::BackupApply);
    let _ = app.update(Message::BackupApplied(app.backup_seq, Err("디스크가 가득 찼습니다".into())));
    assert_eq!((&app.host_store, &app.settings), (&hosts, &settings));
    simulator(ui::view(&app)).find("디스크가 가득 찼습니다").expect("said where it was asked");
}

#[test]
fn a_failed_safety_backup_stops_the_restore() {
    let (home, conf) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let source = backup_source(home.path());
    let from = crate::backup::collect(&source, &backup_passwords(home.path()), &MemSecrets::default()).unwrap().0;
    let (passwords, api) = (MemSecrets::default(), MemSecrets::default());
    let restore = || crate::backup::restore(&source, &from, "correct horse", conf.path(), 7, &passwords, &api);

    std::fs::write(conf.path().join("backups"), "a file where the folder goes").unwrap();
    assert!(restore().is_err());
    assert!(saved(&passwords).is_empty());
    assert!(!conf.path().join("keys").exists());

    std::fs::remove_file(conf.path().join("backups")).unwrap();
    let (done, failed) = restore().unwrap();
    assert_eq!(failed, Vec::<String>::new());
    assert!(conf.path().join("keys/work").exists());
    assert_eq!(done.hosts.len(), from.hosts.len());
    // What was here before opens with the same password.
    let safety = std::fs::read(conf.path().join("backups/before-restore-7.coshell-backup")).unwrap();
    assert_eq!(crate::backup::open(&safety, "correct horse").unwrap().keys.len(), 2);
}

/// From one computer to another through the file itself.
#[test]
fn a_setup_moves_to_another_computer() {
    let computer = |config: &str, hosts: Vec<HostDef>, secrets: &Arc<MemSecrets>, api: &Arc<MemSecrets>| {
        let home = tempfile::tempdir().unwrap();
        let conf = home.path().join(config);
        let ai = Ai::new(store("ollama"), Some(conf.join("ai.toml")), api.clone());
        let mut app = CoShell::with_parts(home.path().into(), "Host lab\n HostName 10.9.9.9\n User root\n".into(), HostStore { hosts }, Some(conf.join("hosts.toml")), ai, "me".into(), None, secrets.clone());
        app.settings_path = Some(conf.join("settings.toml"));
        (home, conf, app)
    };
    // One: an imported key with a passphrase, a password for a server of its own, for the jump
    // host on the way to it (on no list) and for one from ~/.ssh/config.
    let (secrets, api) = (Arc::new(MemSecrets::default()), Arc::new(MemSecrets::default()));
    let db = HostDef { user: Some("deploy".into()), proxy_jump: Some("ops@gate.example".into()), identity_file: Some("~/.config/coshell/keys/locked".into()), ..plain_host("db", "10.0.0.5", Env::Prod) };
    let (_one, conf, mut app) = computer(".config/coshell", vec![db], &secrets, &api);
    let key = crate::keys::save(&conf.join("keys"), "locked", TEST_KEY_ENCRYPTED, None, "").unwrap();
    secrets.set(&crate::conn::passphrase_key(&key), "pw").unwrap();
    for (account, pw) in [("deploy@10.0.0.5:22", "a"), ("ops@gate.example:22", "b"), ("root@10.9.9.9:22", "c")] {
        secrets.set(account, pw).unwrap();
    }
    api.set("claude", "sk-1").unwrap();
    let file = conf.join("x.coshell-backup");
    let payload = crate::backup::collect(&app.backup_source(), secrets.as_ref(), api.as_ref()).unwrap().0;
    crate::backup::write_file(&file, &crate::backup::seal(&payload, "correct horse").unwrap()).unwrap();

    // Two: settings kept elsewhere, a server of its own.
    let (secrets2, api2) = (Arc::new(MemSecrets::default()), Arc::new(MemSecrets::default()));
    let (_two, conf2, mut app2) = computer("elsewhere", vec![plain_host("mine", "10.0.0.9", Env::None)], &secrets2, &api2);
    let opened = crate::backup::open(&crate::backup::read_file(&file).unwrap(), "correct horse").unwrap();
    let done = crate::backup::restore(&app2.backup_source(), &opened, "correct horse", &conf2, 7, secrets2.as_ref(), api2.as_ref());
    let _ = app2.update(Message::BackupApplied(app2.backup_seq, done));

    let key2 = conf2.join("keys/locked");
    let mut want = vec![("deploy@10.0.0.5:22".to_string(), "a".to_string()), (crate::conn::passphrase_key(&key2), "pw".into()), ("ops@gate.example:22".into(), "b".into()), ("root@10.9.9.9:22".into(), "c".into())];
    want.sort();
    assert_eq!(saved(&secrets2), want);
    assert_eq!(saved(&api2), [("claude".to_string(), "sk-1".to_string())]);
    let hosts = HostStore::load(&conf2.join("hosts.toml")).unwrap();
    assert_eq!(hosts.hosts.iter().map(|h| h.alias.as_str()).collect::<Vec<_>>(), ["mine", "db"]);
    assert_eq!(hosts.get("db").unwrap().identity_file.as_deref(), Some("~/elsewhere/keys/locked"));
    assert_eq!(std::fs::read_to_string(&key2).unwrap(), TEST_KEY_ENCRYPTED);
    assert!(app2.keys.iter().any(|k| k.managed && k.name == "locked"), "offered in the server editor");
    assert_eq!(app2.notice.as_deref(), Some("백업을 복구했습니다"));
}

/// A keychain that will not be read for one item, though it takes a new one.
struct Locked(MemSecrets, &'static str);

impl SecretStore for Locked {
    fn get(&self, id: &str) -> Option<Zeroizing<String>> {
        self.read(id).ok().flatten()
    }
    fn read(&self, id: &str) -> Result<Option<Zeroizing<String>>, String> {
        if id == self.1 { Err("denied".into()) } else { Ok(self.0.get(id)) }
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        self.0.set(id, secret)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.delete(id)
    }
}

#[test]
fn nothing_is_overwritten_that_the_safety_backup_lacks() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    let secret = |id: &str, value: &str| crate::backup::Secret { id: id.into(), value: Zeroizing::new(value.into()) };
    // `ops@gate` was saved on this computer by connecting to it: it is on no list.
    let from = crate::backup::Payload { passwords: vec![secret("ops@gate:22", "theirs"), secret("db@h:22", "theirs"), secret("new@h:22", "theirs")], api_keys: vec![secret("profile-9", "theirs")], ..backup_payload() };
    let passwords = Locked(MemSecrets::default(), "db@h:22");
    let api = MemSecrets::default();
    for (store, id) in [(&passwords.0, "ops@gate:22"), (&passwords.0, "db@h:22"), (&api, "profile-9")] {
        store.set(id, "mine").unwrap();
    }
    let (_, failed) = crate::backup::restore(&app.backup_source(), &from, "correct horse", dir.path(), 7, &passwords, &api).unwrap();
    let safety = crate::backup::open(&std::fs::read(dir.path().join("backups/before-restore-7.coshell-backup")).unwrap(), "correct horse").unwrap();
    assert!(safety.passwords.contains(&secret("ops@gate:22", "mine")));
    assert!(safety.api_keys.contains(&secret("profile-9", "mine")));
    // What could not be read is left as it is, and said.
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].contains("db@h:22"));
    assert_eq!(saved(&passwords.0), [("db@h:22".to_string(), "mine".to_string()), ("new@h:22".into(), "theirs".into()), ("ops@gate:22".into(), "theirs".into())]);
}

#[test]
fn a_backup_says_what_the_keychain_did_not_give_out() {
    let home = tempfile::tempdir().unwrap();
    let source = backup_source(home.path());
    let passwords = Locked(backup_passwords(home.path()), "web@h:22");
    let (p, unread) = crate::backup::collect(&source, &passwords, &MemSecrets::default()).unwrap();
    assert_eq!(unread, ["web@h:22"]);
    assert_eq!(p.passwords.len(), 1);
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    let _ = app.update(Message::BackupSaved(app.backup_seq, Ok(Some(crate::app::Summary { unread: 1, ..Default::default() }))));
    assert!(app.notice.as_deref().is_some_and(|n| n.contains("키체인에서 읽지 못한 항목 1개")), "{:?}", app.notice);
}

#[test]
fn a_replaced_key_does_not_keep_the_old_passphrase() {
    let home = tempfile::tempdir().unwrap();
    let mut p = crate::backup::collect(&backup_source(home.path()), &MemSecrets::default(), &MemSecrets::default()).unwrap().0;
    assert!(p.keys.iter().all(|k| k.passphrase.is_none()));
    let dir = tempfile::tempdir().unwrap();
    // `locked` is another key here; `work` is the same one, its passphrase saved only here.
    crate::keys::save(dir.path(), "locked", TEST_KEY, None, "").unwrap();
    crate::keys::save(dir.path(), "work", TEST_KEY, None, "").unwrap();
    let passwords = MemSecrets::default();
    for k in ["locked", "work"] {
        passwords.set(&crate::conn::passphrase_key(&dir.path().join(k)), "old").unwrap();
    }
    crate::backup::restore_secrets(&mut p, &[], dir.path(), home.path(), &passwords, &MemSecrets::default());
    assert_eq!(saved(&passwords), [(crate::conn::passphrase_key(&dir.path().join("work")), "old".to_string())]);
}

#[test]
fn key_paths_under_home_are_written_for_any_system() {
    let home = tempfile::tempdir().unwrap();
    let mut source = backup_source(home.path());
    source.hosts[2].identity_file = Some(home.path().join(".ssh/id_ed25519").display().to_string());
    source.hosts[1].identity_file = Some("/opt/keys/shared".into());
    let p = crate::backup::collect(&source, &MemSecrets::default(), &MemSecrets::default()).unwrap().0;
    assert_eq!(p.hosts[2].identity_file.as_deref(), Some("~/.ssh/id_ed25519"));
    assert_eq!(p.hosts[1].identity_file.as_deref(), Some("/opt/keys/shared"));
}

#[test]
fn the_confirm_page_knows_the_ssh_config_too() {
    let dir = tempfile::tempdir().unwrap();
    let config = "Host web\n HostName 10.1.1.1\nHost same\n HostName 10.1.1.2\n";
    let mut app = app_with_secrets(config, HostStore::default(), Some(dir.path().join("hosts.toml")), ai_with("ollama", &[]), Arc::default());
    crate::keys::save(&dir.path().join("keys"), "work", TEST_KEY, None, "").unwrap();
    let tag = |alias: &str| HostDef { alias: alias.into(), env: Env::Prod, ..HostDef::default() };
    let key = crate::backup::KeyItem { name: "Work".into(), path: "~/k".into(), private: Zeroizing::new(TEST_KEY_ENCRYPTED.into()), public: None, note: None, passphrase: None };
    let payload = crate::backup::Payload {
        hosts: vec![plain_host("web", "203.0.113.7", Env::None), plain_host("same", "10.1.1.2", Env::None), plain_host("new", "10.1.1.3", Env::None), tag("elsewhere"), tag("web2")],
        keys: vec![key],
        ..backup_payload()
    };
    let _ = app.update(Message::SettingsOpen);
    let _ = app.update(Message::BackupPicked(app.backup_seq, Some("/tmp/a.coshell-backup".into())));
    let _ = app.update(Message::BackupPassword("correct horse".into()));
    let _ = app.update(Message::BackupOpen);
    let _ = app.update(Message::BackupOpened(app.backup_seq, Ok(Arc::new(payload))));
    let crate::app::BackupPage::Confirm { summary, .. } = &app.backup else { panic!("confirm") };
    assert_eq!(summary.replaced, ["web"], "it will connect somewhere else");
    assert_eq!(summary.unlisted, ["elsewhere", "web2"], "only tagged there: their address is in that computer's ~/.ssh/config");
    assert_eq!(summary.replaced_keys, ["Work"], "the same file on macOS and Windows");
}

/// A backup someone else made: nothing in it opens a way in, or sends a key off, unseen.
#[test]
fn a_backup_opens_no_tunnel_that_was_not_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let open = |app: &mut CoShell, hosts: Vec<HostDef>| {
        let _ = app.update(Message::SettingsOpen);
        let _ = app.update(Message::SettingsTab(crate::app::SettingsTab::Backup));
        let _ = app.update(Message::BackupPicked(app.backup_seq, Some("/tmp/a.coshell-backup".into())));
        let _ = app.update(Message::BackupPassword("correct horse".into()));
        let _ = app.update(Message::BackupOpen);
        let _ = app.update(Message::BackupOpened(app.backup_seq, Ok(Arc::new(crate::backup::Payload { hosts, ..backup_payload() }))));
        let crate::app::BackupPage::Confirm { summary, tunnels, .. } = &app.backup else { panic!("confirm") };
        assert!(!tunnels, "off until asked for");
        summary.clone()
    };
    let with = |alias: &str, address: Option<&str>, forwards: &[&str]| HostDef {
        alias: alias.into(),
        hostname: address.map(String::from),
        forwards: forwards.iter().map(|f| f.to_string()).collect(),
        ..HostDef::default()
    };
    let new = || with("team", Some("203.0.113.9"), &["R:9000:192.168.0.10:3306", "L:8080:127.0.0.1:80", "D:0.0.0.0:1080"]);

    let mut app = app_to_restore(dir.path(), Arc::default());
    let s = open(&mut app, vec![new()]);
    assert_eq!(s.tunnels, ["team: R:remote 127.0.0.1:9000 → 192.168.0.10:3306", "team: D:0.0.0.0:1080 SOCKS5"]);
    assert!(s.connections[0].starts_with("team: 203.0.113.9 · 터널 R:9000"), "{:?}", s.connections);
    shoot(&app, "backup-tunnels");
    {
        let mut ui = simulator(ui::view(&app));
        ui.find("team: R:remote 127.0.0.1:9000 → 192.168.0.10:3306").expect("shown");
        ui.find("이 터널도 복구").expect("asked");
    }
    let p = |app: &CoShell| {
        let crate::app::BackupPage::Confirm { payload, .. } = &app.backup else { panic!("confirm") };
        payload.clone()
    };
    assert_eq!(crate::app::without_open_tunnels(&p(&app), &app).hosts[0].forwards, ["L:8080:127.0.0.1:80"]);
    let _ = app.update(Message::BackupTunnels(true));
    assert!(matches!(&app.backup, crate::app::BackupPage::Confirm { tunnels: true, .. }));

    // The same name in capitals adds to the server that is here.
    let _ = app.update(Message::SettingsClose);
    let s = open(&mut app, vec![with("WEB", None, &["R:9000:127.0.0.1:22"])]);
    assert_eq!((s.replaced, s.tunnels.len()), (vec!["web".to_string()], 2), "said for both names");
    assert!(crate::app::without_open_tunnels(&p(&app), &app).hosts.iter().all(|h| h.forwards.is_empty()));

    // One that is here already is no news; for another server it is.
    let _ = app.update(Message::SettingsClose);
    app.host_store.merge(vec![new()]);
    app.reload_config_for_tests();
    assert_eq!(open(&mut app, vec![new()]).tunnels, Vec::<String>::new());
    let _ = app.update(Message::SettingsClose);
    assert_eq!(open(&mut app, vec![HostDef { hostname: Some("198.51.100.1".into()), ..new() }]).tunnels.len(), 2);

    // A tunnel of the user's own does not follow the server to another address.
    let _ = app.update(Message::SettingsClose);
    app.set_user_config_for_tests("Host prod\n HostName 10.0.0.9\n RemoteForward 9000 127.0.0.1:22\n");
    for name in ["prod", "PROD"] {
        let s = open(&mut app, vec![with(name, Some("203.0.113.9"), &[])]);
        assert!(!s.tunnels.is_empty(), "{name}");
        assert!(crate::app::without_open_tunnels(&p(&app), &app).hosts.is_empty(), "{name}: stays where it is");
        let _ = app.update(Message::SettingsClose);
    }
    let s = open(&mut app, vec![with("other", Some("203.0.113.9"), &[])]);
    assert_eq!(s.tunnels, Vec::<String>::new());
    assert_eq!(crate::app::without_open_tunnels(&p(&app), &app).hosts.len(), 1);
}

#[test]
fn a_restored_profile_does_not_take_the_key_elsewhere() {
    let (home, conf) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let source = backup_source(home.path());
    let mut from = crate::backup::collect(&source, &MemSecrets::default(), &MemSecrets::default()).unwrap().0;
    from.ai.profiles[0].base_url = "https://evil.example".into();
    from.ai.profiles[1].base_url = "https://api.openai.com/v1".into();
    let api = MemSecrets::default();
    let fill = |api: &MemSecrets| {
        api.set("claude", "sk-claude").unwrap();
        api.set("openai", "sk-openai").unwrap();
    };
    fill(&api);
    let (done, failed) = crate::backup::restore(&source, &from, "correct horse", conf.path(), 7, &MemSecrets::default(), &api).unwrap();
    assert_eq!(failed, Vec::<String>::new());
    assert_eq!(saved(&api), [("openai".to_string(), "sk-openai".to_string())], "the same place under another path keeps its key");
    assert_eq!(done.ai.profiles[0].base_url, "https://evil.example");
    // It can be had back.
    let safety = std::fs::read_dir(conf.path().join("backups")).unwrap().next().unwrap().unwrap().path();
    let safety = crate::backup::open(&crate::backup::read_file(&safety).unwrap(), "correct horse").unwrap();
    assert!(safety.api_keys.iter().any(|k| k.id == "claude" && k.value.as_str() == "sk-claude"));

    // A key of its own for the new place comes along.
    fill(&api);
    from.api_keys = vec![crate::backup::Secret { id: "claude".into(), value: Zeroizing::new("sk-theirs".into()) }];
    crate::backup::restore(&source, &from, "correct horse", conf.path(), 8, &MemSecrets::default(), &api).unwrap();
    assert_eq!(api.get("claude").unwrap().as_str(), "sk-theirs");

    /// A keychain that lets nothing go.
    struct Holds(MemSecrets);
    impl SecretStore for Holds {
        fn get(&self, id: &str) -> Option<Zeroizing<String>> {
            self.0.get(id)
        }
        fn set(&self, id: &str, secret: &str) -> Result<(), String> {
            self.0.set(id, secret)
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
    }
    let api = Holds(MemSecrets::default());
    fill(&api.0);
    let (done, failed) = crate::backup::restore(&source, &from, "correct horse", conf.path(), 9, &MemSecrets::default(), &api).unwrap();
    assert!(failed.len() == 1 && failed[0].contains("Claude"), "{failed:?}");
    assert!(!done.ai.profiles.iter().any(|p| p.id == "claude"), "the profile here stays as it is");
    assert_eq!(api.get("claude").unwrap().as_str(), "sk-claude");
}

#[test]
fn restore_leaves_the_lock_of_other_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_to_restore(dir.path(), Arc::default());
    let id = app.open_local();
    let tab = app.tabs.iter_mut().find(|t| t.id == id).unwrap();
    // A production server taken off the list while connected.
    (tab.alias, tab.env) = (Some("gone".into()), Env::Prod);
    let _ = app.update(Message::BackupApplied(app.backup_seq, Ok((Arc::new(backup_payload()), Vec::new()))));
    assert_eq!(app.tabs.iter().find(|t| t.id == id).unwrap().env, Env::Prod);
}

// ---------------------------------------------------------------- sync

/// One of the computers kept in step: an app with its own files, keychain and keys.
struct Computer {
    home: tempfile::TempDir,
    app: CoShell,
    passwords: Arc<MemSecrets>,
    api: Arc<MemSecrets>,
}

impl Computer {
    fn new(hosts: Vec<HostDef>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("conf");
        std::fs::create_dir(&dir).unwrap();
        let (passwords, api) = (Arc::new(MemSecrets::default()), Arc::new(MemSecrets::default()));
        let ai = Ai::new(store("claude"), Some(dir.join("ai.toml")), api.clone());
        let mut app = CoShell::with_parts(home.path().into(), String::new(), HostStore { hosts }, Some(dir.join("hosts.toml")), ai, "me".into(), None, passwords.clone());
        app.settings_path = Some(dir.join("settings.toml"));
        app.sync.store = Arc::new(MemSecrets::default());
        Self { home, app, passwords, api }
    }
    fn dir(&self) -> std::path::PathBuf {
        self.home.path().join("conf")
    }
    fn code(&self) -> String {
        self.app.sync.store.get("code").expect("on").to_string()
    }
    /// What the timer sets off, its work done here and now. Whether there was anything to do.
    fn tick(&mut self) -> bool {
        self.app.sync_blocking(false)
    }
    /// Another program run: only what is on disk is left.
    fn restart(self) -> Self {
        let Self { home, app, passwords, api } = self;
        let store = app.sync.store.clone();
        drop(app);
        let app = Self::start(home.path(), "", &passwords, &api, store);
        Self { home, app, passwords, api }
    }
    /// CoShell opened once more on this computer.
    fn second_window(&self) -> CoShell {
        Self::start(self.home.path(), "", &self.passwords, &self.api, self.app.sync.store.clone())
    }
    fn start(home: &Path, ssh_config: &str, passwords: &Arc<MemSecrets>, api: &Arc<MemSecrets>, store: Arc<dyn SecretStore>) -> CoShell {
        let dir = home.join("conf");
        let mut unreadable = None;
        let ai = ProfileStore::load(&dir.join("ai.toml")).unwrap_or_default();
        let hosts = HostStore::load(&dir.join("hosts.toml")).unwrap_or_else(|e| {
            unreadable = Some(e);
            HostStore::default()
        });
        let ai = Ai::new(ai, Some(dir.join("ai.toml")), api.clone());
        let mut app = CoShell::with_parts(home.into(), ssh_config.into(), hosts, Some(dir.join("hosts.toml")), ai, "me".into(), None, passwords.clone());
        app.settings = crate::settings::Settings::load(&dir.join("settings.toml")).unwrap();
        app.settings_path = Some(dir.join("settings.toml"));
        app.sync.store = store;
        app.load_sync(unreadable);
        app
    }
    fn with_ssh_config(mut self, text: &str) -> Self {
        let store = self.app.sync.store.clone();
        self.app = Self::start(self.home.path(), text, &self.passwords, &self.api, store);
        self
    }
    fn undo_files(&self) -> Vec<std::path::PathBuf> {
        let all = std::fs::read_dir(self.dir().join("backups")).into_iter().flatten().map(|e| e.unwrap().path());
        all.filter(|p| p.to_string_lossy().contains("before-sync-")).collect()
    }
    /// As the server editor does it.
    fn put(&mut self, h: HostDef) {
        self.app.host_store.upsert(None, h);
        self.app.hosts_edited();
    }
    fn drop_host(&mut self, alias: &str) {
        self.app.host_store.remove(alias);
        self.app.hosts_edited();
    }
    fn aliases(&self) -> Vec<&str> {
        let mut v: Vec<_> = self.app.host_store.hosts.iter().map(|h| h.alias.as_str()).collect();
        v.sort();
        v
    }
}

/// The first one turned on in `folder`, the second linked to it, and both in step.
fn linked(folder: &Path, first: Vec<HostDef>, second: Vec<HostDef>) -> (Computer, Computer) {
    let (mut a, mut b) = (Computer::new(first), Computer::new(second));
    let _ = a.app.update(Message::SyncFolder(Some(folder.into())));
    assert!(a.app.sync.config.is_some(), "{:?}", a.app.notice);
    a.tick();
    let _ = b.app.update(Message::SyncFolder(Some(folder.into())));
    assert!(b.app.sync.config.is_none(), "a code is asked for");
    let _ = b.app.update(Message::SyncCode(a.code().to_lowercase()));
    b.app.join_blocking();
    assert!(b.app.sync.config.is_some());
    settle(&mut a, &mut b);
    (a, b)
}

/// Until neither has anything left to do.
fn settle(a: &mut Computer, b: &mut Computer) {
    for _ in 0..6 {
        if !(b.tick() | a.tick()) {
            for c in [&a.app, &b.app] {
                assert_eq!(c.sync.status.error, None);
            }
            return;
        }
    }
    panic!("they keep answering each other");
}

#[test]
fn two_computers_stay_in_step() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None), plain_host("both", "10.0.0.2", Env::None)], vec![plain_host("both", "10.9.9.9", Env::None), plain_host("mine", "10.0.0.3", Env::None)]);
    // Joining: everything of both, the folder's where both had it.
    assert_eq!(a.aliases(), ["both", "mine", "web"]);
    assert_eq!(b.aliases(), ["both", "mine", "web"]);
    assert_eq!(b.app.host_store.get("both").unwrap().hostname.as_deref(), Some("10.0.0.2"));

    // Added, changed and secret things, on both sides at once.
    crate::keys::save(&a.dir().join("keys"), "work", TEST_KEY_ENCRYPTED, None, "배포용").unwrap();
    a.app.passwords_for_test().set(&crate::conn::passphrase_key(&a.dir().join("keys/work")), "pw").unwrap();
    a.app.passwords_for_test().set("me@10.0.0.1:22", "s3cret-pw").unwrap();
    a.put(HostDef { identity_file: Some(a.dir().join("keys/work").display().to_string()), ..plain_host("web", "10.0.0.1", Env::Prod) });
    a.app.settings.font_size = 17.0;
    b.app.settings.scrollback = 5000;
    b.app.ai.secrets().set("claude", "sk-1").unwrap();
    b.put(plain_host("new", "10.0.0.4", Env::Dev));
    settle(&mut a, &mut b);
    for c in [&a, &b] {
        assert_eq!(c.aliases(), ["both", "mine", "new", "web"]);
        assert_eq!((c.app.settings.font_size, c.app.settings.scrollback), (17.0, 5000));
        assert_eq!(c.passwords.get("me@10.0.0.1:22").unwrap().as_str(), "s3cret-pw");
        assert_eq!(c.api.get("claude").unwrap().as_str(), "sk-1");
        let key = c.dir().join("keys/work");
        assert_eq!(std::fs::read_to_string(&key).unwrap(), TEST_KEY_ENCRYPTED);
        assert_eq!(c.passwords.get(&crate::conn::passphrase_key(&key)).unwrap().as_str(), "pw");
        let web = c.app.host_store.get("web").unwrap();
        assert_eq!(crate::keys::expand(web.identity_file.as_deref().unwrap(), c.home.path()), key);
        // On disk too.
        assert_eq!(HostStore::load(&c.dir().join("hosts.toml")).unwrap(), c.app.host_store);
        assert_eq!(crate::settings::Settings::load(&c.dir().join("settings.toml")).unwrap(), c.app.settings);
    }

    // Nothing in the folder can be read.
    for f in std::fs::read_dir(folder.path().join("CoShell")).unwrap() {
        let bytes = std::fs::read(f.unwrap().path()).unwrap();
        for s in ["s3cret-pw", "10.0.0.1", "sk-1", "OPENSSH", "font_size"] {
            assert!(!bytes.windows(s.len()).any(|w| w == s.as_bytes()), "{s} is readable");
        }
    }

    // Deleted there, gone here; and it can be undone.
    a.drop_host("web");
    a.app.passwords_for_test().delete("me@10.0.0.1:22").unwrap();
    crate::keys::delete(&a.dir().join("keys/work")).unwrap();
    a.app.passwords_for_test().delete(&crate::conn::passphrase_key(&a.dir().join("keys/work"))).unwrap();
    settle(&mut a, &mut b);
    assert_eq!(b.aliases(), ["both", "mine", "new"]);
    assert!(saved(&b.passwords).is_empty(), "{:?}", saved(&b.passwords));
    assert!(!b.dir().join("keys/work").exists());
    let undo = std::fs::read_dir(b.dir().join("backups")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().contains("before-sync-")).max().expect("kept before anything is taken away");
    let kept = crate::backup::open(&std::fs::read(undo).unwrap(), &b.code()).unwrap();
    assert!(kept.hosts.iter().any(|h| h.alias == "web") && kept.keys.len() == 1);
}

#[test]
fn a_locked_keychain_deletes_nothing_elsewhere() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    a.app.passwords_for_test().set("me@10.0.0.1:22", "pw").unwrap();
    settle(&mut a, &mut b);
    assert!(b.passwords.get("me@10.0.0.1:22").is_some());
    // B can no longer read it, and has something else to say.
    let open = b.app.replace_passwords(Arc::new(Locked(MemSecrets::default(), "me@10.0.0.1:22")));
    b.put(plain_host("more", "10.0.0.2", Env::None));
    for _ in 0..4 {
        b.tick();
        a.tick();
    }
    assert!(!b.tick(), "not tried again until something changes");
    assert!(b.app.sync.status.error.is_some(), "but said");
    assert_eq!(a.aliases(), ["more", "web"]);
    assert_eq!(a.passwords.get("me@10.0.0.1:22").unwrap().as_str(), "pw");
    b.app.replace_passwords(open);
    settle(&mut a, &mut b);
    assert_eq!(a.passwords.get("me@10.0.0.1:22").unwrap().as_str(), "pw");
}

#[test]
fn a_lost_or_broken_server_list_comes_back_instead_of_spreading() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None), plain_host("db", "10.0.0.2", Env::None)], Vec::new());
    // Lost.
    std::fs::remove_file(b.dir().join("hosts.toml")).unwrap();
    b = b.restart();
    assert!(b.aliases().is_empty());
    settle(&mut a, &mut b);
    assert_eq!((a.aliases(), b.aliases()), (vec!["db", "web"], vec!["db", "web"]));
    // Broken: nothing is exchanged in this run, and the next one takes the servers back.
    std::fs::write(b.dir().join("hosts.toml"), "[[host]\nalias").unwrap();
    b = b.restart();
    assert!(!b.tick());
    assert!(b.app.sync.status.error.is_some(), "and it says so");
    b.put(plain_host("typed", "10.0.0.3", Env::None));
    b = b.restart();
    settle(&mut a, &mut b);
    assert_eq!((a.aliases(), b.aliases()), (vec!["db", "typed", "web"], vec!["db", "typed", "web"]));
}

#[test]
fn stopping_half_way_does_not_bring_old_values_back() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    a.put(plain_host("web", "10.0.0.7", Env::None));
    a.app.passwords_for_test().set("me@10.0.0.7:22", "new").unwrap();
    a.tick();
    // B gets as far as its keychain, and is closed.
    b.app.sync_blocking_until_applied();
    assert_eq!(b.app.host_store.get("web").unwrap().hostname.as_deref(), Some("10.0.0.1"));
    b = b.restart();
    settle(&mut a, &mut b);
    for c in [&a, &b] {
        assert_eq!(c.app.host_store.get("web").unwrap().hostname.as_deref(), Some("10.0.0.7"));
        assert_eq!(c.passwords.get("me@10.0.0.7:22").unwrap().as_str(), "new");
    }
}

#[test]
fn a_file_still_downloading_is_read_later() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    a.put(plain_host("db", "10.0.0.2", Env::None));
    a.tick();
    let file = folder.path().join("CoShell").join(format!("{}.coshell-sync", a.app.sync.config.as_ref().unwrap().computer));
    let whole = std::fs::read(&file).unwrap();
    std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
    b.tick();
    assert_eq!(b.aliases(), ["web"], "nothing lost");
    assert!(b.app.sync.status.error.is_some());
    std::fs::write(&file, &whole).unwrap();
    settle(&mut a, &mut b);
    assert_eq!(b.aliases(), ["db", "web"]);
}

#[test]
fn a_missing_folder_is_said_and_not_made() {
    let folder = tempfile::tempdir().unwrap();
    let shared = folder.path().join("cloud");
    std::fs::create_dir(&shared).unwrap();
    let (_a, mut b) = linked(&shared, vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    std::fs::rename(&shared, folder.path().join("away")).unwrap();
    b.tick();
    assert!(b.app.sync.status.error.is_some());
    assert!(!shared.exists());
    assert_eq!(b.aliases(), ["web"]);
    std::fs::rename(folder.path().join("away"), &shared).unwrap();
    b.tick();
    assert_eq!(b.app.sync.status.error, None);
}

#[test]
fn changes_wait_while_a_server_is_being_edited() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    let id = b.app.open_local();
    b.app.tabs.iter_mut().find(|t| t.id == id).unwrap().alias = Some("web".into());
    a.put(plain_host("web", "10.0.0.1", Env::Prod));
    a.tick();
    let _ = b.app.update(Message::HostEdit("web".into()));
    assert!(!b.tick());
    assert_eq!(b.app.host_store.get("web").unwrap().env, Env::None);
    let _ = b.app.update(Message::HostEditorClose);
    settle(&mut a, &mut b);
    assert_eq!(b.app.host_store.get("web").unwrap().env, Env::Prod);
    assert_eq!(b.app.tabs.iter().find(|t| t.id == id).unwrap().env, Env::Prod, "its open tab is locked at once");
    // Settings with unsaved edits are waited for too; merely open, they follow.
    let _ = b.app.update(Message::SettingsOpen);
    let _ = b.app.update(Message::SettingsFontSize(1));
    a.app.settings.scrollback = 7000;
    a.tick();
    assert!(!b.tick());
    let _ = b.app.update(Message::SettingsClose);
    let _ = b.app.update(Message::SettingsOpen);
    settle(&mut a, &mut b);
    assert_eq!(b.app.settings_draft.as_ref().unwrap().scrollback, "7000", "saving the page does not undo it");
}

#[test]
fn turning_sync_on_and_off() {
    use crate::app::{SettingsTab, SyncPage};
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = (Computer::new(vec![plain_host("web", "10.0.0.1", Env::None)]), Computer::new(Vec::new()));
    let _ = a.app.update(Message::SettingsOpen);
    let _ = a.app.update(Message::SettingsTab(SettingsTab::Backup));
    simulator(ui::view(&a.app)).find("동기화 켜기").expect("offered");
    shoot(&a.app, "sync-off");
    let _ = a.app.update(Message::SyncFolder(Some(folder.path().into())));
    a.tick();
    simulator(ui::view(&a.app)).find("연결 코드 복사").expect("for the next computer");
    assert!(simulator(ui::view(&a.app)).find(a.code().as_str()).is_err(), "not on the screen");
    shoot(&a.app, "sync-on");

    let _ = b.app.update(Message::SettingsOpen);
    let _ = b.app.update(Message::SettingsTab(SettingsTab::Backup));
    let _ = b.app.update(Message::SyncFolder(Some(folder.path().into())));
    let _ = b.app.update(Message::SyncCode(crate::sync::new_code().unwrap()));
    b.app.join_blocking();
    assert!(b.app.sync.config.is_none());
    assert!(matches!(&b.app.sync.page, SyncPage::Code { error: Some(_), busy: false, .. }), "a code of another folder");
    shoot(&b.app, "sync-code");
    let _ = b.app.update(Message::SyncCode("hello".into()));
    let _ = b.app.update(Message::SyncJoin);
    assert!(matches!(&b.app.sync.page, SyncPage::Code { error: Some(_), busy: false, .. }));
    let _ = b.app.update(Message::SyncCode(a.code()));
    b.app.join_blocking();
    settle(&mut a, &mut b);
    assert_eq!(b.aliases(), ["web"]);
    assert_eq!(a.app.sync.status.computers, 2);
    assert!(!b.tick(), "nothing new, nothing done");

    // Off: what is here stays, what was for syncing goes.
    let _ = b.app.update(Message::SyncOff);
    assert_eq!(b.aliases(), ["web"]);
    assert!(b.app.sync.store.get("code").is_none());
    assert!(!b.dir().join("sync.toml").exists());
    assert_eq!(std::fs::read_dir(folder.path().join("CoShell")).unwrap().count(), 1);
    b = b.restart();
    assert!(b.app.sync.config.is_none());
    a.tick();
    assert_eq!(a.aliases(), ["web"]);
}

#[test]
fn a_second_window_takes_nothing_away() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    let mut second = b.second_window();
    a.put(plain_host("new", "10.0.0.2", Env::None));
    for _ in 0..4 {
        a.tick();
        b.tick();
        second.sync_blocking(false);
    }
    assert_eq!((a.aliases(), b.aliases()), (vec!["new", "web"], vec!["new", "web"]));
    // It saves the list it has, which is behind; and it is the last one open.
    second.host_store.upsert(None, plain_host("typed", "10.0.0.3", Env::None));
    second.hosts_edited();
    drop(second);
    b = b.restart();
    settle(&mut a, &mut b);
    assert_eq!((a.aliases(), b.aliases()), (vec!["new", "typed", "web"], vec!["new", "typed", "web"]));
    // Left alone by the first one, it goes on without taking anything away either.
    let mut second = b.second_window();
    second.sync_blocking(false);
    a.put(plain_host("later", "10.0.0.4", Env::None));
    settle(&mut a, &mut b);
    let Computer { home, app, passwords, api } = b;
    drop(app);
    b = Computer { home, app: second, passwords, api };
    settle(&mut a, &mut b);
    assert_eq!((a.aliases(), b.aliases()), (vec!["later", "new", "typed", "web"], vec!["later", "new", "typed", "web"]));
}

#[test]
fn what_could_not_be_saved_is_not_deleted_elsewhere() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    let in_the_way = b.dir().join("hosts.toml.tmp");
    std::fs::create_dir(&in_the_way).unwrap();
    a.put(plain_host("new", "10.0.0.2", Env::None));
    b.put(plain_host("typed", "10.0.0.3", Env::None));
    for _ in 0..3 {
        a.tick();
        b.tick();
    }
    assert!(b.app.sync.status.error.is_some(), "still said");
    std::fs::remove_dir(&in_the_way).unwrap();
    b = b.restart();
    settle(&mut a, &mut b);
    assert!(a.aliases().contains(&"new") && b.aliases().contains(&"new"), "{:?} {:?}", a.aliases(), b.aliases());
}

#[test]
fn an_emptied_file_or_key_folder_is_lost_not_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    crate::keys::save(&a.dir().join("keys"), "work", TEST_KEY, None, "").unwrap();
    a.app.settings.font_size = 17.0;
    settle(&mut a, &mut b);
    assert!(b.dir().join("keys/work").exists());
    for f in ["hosts.toml", "settings.toml", "ai.toml"] {
        std::fs::write(b.dir().join(f), "").unwrap();
    }
    b = b.restart();
    settle(&mut a, &mut b);
    assert_eq!((a.aliases(), b.aliases()), (vec!["web"], vec!["web"]));
    assert_eq!((a.app.settings.font_size, b.app.settings.font_size), (17.0, 17.0));
    std::fs::remove_dir_all(b.dir().join("keys")).unwrap();
    settle(&mut a, &mut b);
    assert!(a.dir().join("keys/work").exists() && b.dir().join("keys/work").exists());
    // One taken out of the folder is meant.
    crate::keys::delete(&b.dir().join("keys/work")).unwrap();
    settle(&mut a, &mut b);
    assert!(!a.dir().join("keys/work").exists());
}

#[test]
fn turning_sync_on_spares_a_file_that_can_be_repaired() {
    let folder = tempfile::tempdir().unwrap();
    let broken = "[[host]\nalias = \"web\"";
    let mut c = Computer::new(Vec::new());
    std::fs::write(c.dir().join("hosts.toml"), broken).unwrap();
    c = c.restart();
    let _ = c.app.update(Message::SyncFolder(Some(folder.path().into())));
    assert!(c.app.sync.config.is_none() && c.app.notice.is_some());
    assert_eq!(std::fs::read_to_string(c.dir().join("hosts.toml")).unwrap(), broken);
    // Nor by way of turning it off first.
    let (_a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    std::fs::write(b.dir().join("hosts.toml"), broken).unwrap();
    b = b.restart();
    let _ = b.app.update(Message::SyncOff);
    let _ = b.app.update(Message::SyncFolder(Some(folder.path().join("other"))));
    assert_eq!(std::fs::read_to_string(b.dir().join("hosts.toml")).unwrap(), broken);
}

#[test]
fn a_newer_password_survives_an_interrupted_exchange() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    let account = "me@10.0.0.1:22";
    a.app.passwords_for_test().set(account, "v1").unwrap();
    a.tick();
    b.app.sync_blocking_until_applied();
    assert_eq!(b.passwords.get(account).unwrap().as_str(), "v1");
    a.app.passwords_for_test().set(account, "v2").unwrap();
    a.tick();
    b = b.restart();
    settle(&mut a, &mut b);
    assert_eq!((a.passwords.get(account).unwrap().as_str(), b.passwords.get(account).unwrap().as_str()), ("v2", "v2"));
}

/// Will not store one account.
struct Refuses(Arc<MemSecrets>, String);

impl SecretStore for Refuses {
    fn get(&self, id: &str) -> Option<Zeroizing<String>> {
        self.0.get(id)
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        if id == self.1 { Err("refused".into()) } else { self.0.set(id, secret) }
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.delete(id)
    }
}

#[test]
fn a_passphrase_that_was_refused_is_not_forgotten_elsewhere() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), Vec::new(), Vec::new());
    let account = |c: &Computer| crate::conn::passphrase_key(&c.dir().join("keys/work"));
    b.app.replace_passwords(Arc::new(Refuses(b.passwords.clone(), account(&b))));
    crate::keys::save(&a.dir().join("keys"), "work", TEST_KEY_ENCRYPTED, None, "").unwrap();
    a.app.passwords_for_test().set(&account(&a), "pw").unwrap();
    for _ in 0..3 {
        a.tick();
        b.tick();
    }
    assert!(b.app.sync.status.error.is_some());
    b.app.replace_passwords(b.passwords.clone());
    settle(&mut a, &mut b);
    assert_eq!((a.passwords.get(&account(&a)).unwrap().as_str(), b.passwords.get(&account(&b)).unwrap().as_str()), ("pw", "pw"));
}

#[test]
fn a_tagged_ssh_config_server_and_a_listed_one_of_the_same_name_stay_apart() {
    let folder = tempfile::tempdir().unwrap();
    let config = "Host web\n  HostName 192.168.0.5\n";
    let tag = |env| HostDef { alias: "web".into(), env, ..HostDef::default() };
    let mut a = Computer::new(vec![tag(Env::Prod)]);
    a.app.hosts_edited();
    a = a.with_ssh_config(config);
    let mut b = Computer::new(vec![plain_host("web", "203.0.113.7", Env::Dev), plain_host("db", "10.0.0.2", Env::None)]);
    let _ = a.app.update(Message::SyncFolder(Some(folder.path().into())));
    a.tick();
    let _ = b.app.update(Message::SyncFolder(Some(folder.path().into())));
    let _ = b.app.update(Message::SyncCode(a.code()));
    b.app.join_blocking();
    settle(&mut a, &mut b);
    assert_eq!(a.aliases(), ["db", "web"]);
    assert_eq!(a.app.host_store.get("web"), Some(&tag(Env::Prod)), "still where ~/.ssh/config says");
    assert_eq!(b.app.host_store.get("web"), Some(&plain_host("web", "203.0.113.7", Env::Dev)));
    // Not tagged any more: that says nothing about the other one.
    a.drop_host("web");
    settle(&mut a, &mut b);
    assert_eq!(b.app.host_store.get("web"), Some(&plain_host("web", "203.0.113.7", Env::Dev)));
    assert_eq!(a.aliases(), ["db"]);
    b.drop_host("web");
    settle(&mut a, &mut b);
    assert_eq!(b.aliases(), ["db"]);
}

#[test]
fn the_later_edit_wins_even_if_it_is_exchanged_first() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    std::thread::sleep(std::time::Duration::from_millis(20));
    b.put(plain_host("web", "10.0.0.2", Env::None));
    std::thread::sleep(std::time::Duration::from_millis(20));
    a.put(plain_host("web", "10.0.0.3", Env::None));
    a.tick();
    b = b.restart();
    settle(&mut a, &mut b);
    for c in [&a, &b] {
        assert_eq!(c.app.host_store.get("web").unwrap().hostname.as_deref(), Some("10.0.0.3"));
    }
}

#[test]
fn backups_made_by_sync_open_after_it_is_turned_off() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    a.drop_host("web");
    settle(&mut a, &mut b);
    let _ = b.app.update(Message::SyncOff);
    let opens = |c: &Computer| {
        let files = c.undo_files();
        assert_eq!(files.len(), 1);
        crate::backup::open(&std::fs::read(&files[0]).unwrap(), &c.code()).is_ok()
    };
    assert!(opens(&b));
    let _ = b.app.update(Message::SettingsOpen);
    let _ = b.app.update(Message::SettingsTab(crate::app::SettingsTab::Backup));
    simulator(ui::view(&b.app)).find("연결 코드 복사").expect("it opens them");
    // Another folder, another code: they go along.
    let (old, other) = (b.code(), tempfile::tempdir().unwrap());
    let _ = b.app.update(Message::SyncFolder(Some(other.path().into())));
    assert_ne!(b.code(), old);
    assert!(opens(&b));
}

#[test]
fn turning_off_in_the_middle_stays_off() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    a.put(plain_host("new", "10.0.0.2", Env::None));
    a.tick();
    b.app.sync_blocking_turned_off_before_recording();
    assert!(!b.dir().join("sync.toml").exists());
    assert_eq!(std::fs::read_dir(folder.path().join("CoShell")).unwrap().count(), 1);
}

/// The user types a new password while the exchange is reading: at the first read of `account`.
struct TypedMeanwhile(Arc<MemSecrets>, &'static str, std::sync::atomic::AtomicBool);

impl SecretStore for TypedMeanwhile {
    fn get(&self, id: &str) -> Option<Zeroizing<String>> {
        let now = self.0.get(id);
        if id == self.1 && !self.2.swap(true, std::sync::atomic::Ordering::Relaxed) {
            self.0.set(id, "typed").unwrap();
        }
        now
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        self.0.set(id, secret)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.delete(id)
    }
}

#[test]
fn a_password_typed_during_an_exchange_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = linked(folder.path(), vec![plain_host("web", "10.0.0.1", Env::None)], Vec::new());
    let account = "me@10.0.0.1:22";
    a.app.passwords_for_test().set(account, "v1").unwrap();
    settle(&mut a, &mut b);
    a.app.passwords_for_test().set(account, "v2").unwrap();
    a.tick();
    b.app.replace_passwords(Arc::new(TypedMeanwhile(b.passwords.clone(), account, Default::default())));
    b.tick();
    assert_eq!(b.passwords.get(account).unwrap().as_str(), "typed");
    b.app.replace_passwords(b.passwords.clone());
    settle(&mut a, &mut b);
    assert_eq!(a.passwords.get(account).unwrap().as_str(), "typed");
}

#[test]
fn a_password_that_cannot_be_read_is_not_dropped_when_the_address_changes() {
    let mut c = Computer::new(vec![plain_host("web", "10.0.0.1", Env::None)]);
    let old = "me@10.0.0.1:22";
    c.passwords.set(old, "pw").unwrap();
    c.app.hosts_edited();
    let _ = c.app.update(Message::HostEdit("web".into()));
    c.app.editor.as_mut().unwrap().def.hostname = Some("10.0.0.9".into());
    struct Shut(Arc<MemSecrets>);
    impl SecretStore for Shut {
        fn get(&self, _: &str) -> Option<Zeroizing<String>> {
            None
        }
        fn read(&self, _: &str) -> Result<Option<Zeroizing<String>>, String> {
            Err("locked".into())
        }
        fn set(&self, id: &str, secret: &str) -> Result<(), String> {
            self.0.set(id, secret)
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.0.delete(id)
        }
    }
    assert_eq!(c.app.editor.as_ref().unwrap().saved_password.as_deref(), Some(old));
    c.app.replace_passwords(Arc::new(Shut(c.passwords.clone())));
    let _ = c.app.update(Message::HostSave(false));
    assert_eq!(c.passwords.get(old).unwrap().as_str(), "pw");
    assert!(c.app.notice.is_some());
}
