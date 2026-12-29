//! The assistant: its messages, and running a command it asked for in the user's terminal.

use super::*;

/// The assistant stops waiting for a command after this (the command itself keeps running):
/// installs and builds take their time.
const AGENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// A command that is not on screen while the shell sits at a prompt is given this long to show up.
const AGENT_LOST: std::time::Duration = std::time::Duration::from_secs(2);
/// How often the terminal is checked while a command runs.
const AGENT_POLL: std::time::Duration = std::time::Duration::from_millis(150);
/// Terminal rows searched for the command and its output.
const AGENT_WATCH_ROWS: usize = 600;

impl CoShell {
    /// Auto and full allow: the reply that just ended asked for a command the mode lets through.
    /// Run it in the user's terminal (they watch it) and read the result off the screen for the model.
    /// No step limit: it goes on until the model answers without a command or the user stops it.
    pub(super) fn agent_step(&mut self, id: TabId) -> Task<Message> {
        let mode = self.mode_of(id);
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        let guarded = tab.env == Env::Prod && self.prod_guard;
        if mode == assist::Agent::Manual {
            return Task::none();
        }
        let Some((index, turn)) = tab.chat.turns.iter().enumerate().next_back().filter(|(_, t)| t.role == Role::Assistant && !t.stopped) else {
            return Task::none();
        };
        let first = assist::segments(&turn.text).into_iter().find_map(|seg| match seg {
            assist::Segment::Code { lang, code, closed: true } if assist::runs_itself(&lang) => Some(assist::command_text(&code)),
            _ => None,
        });
        match first.filter(|c| assist::auto_runnable(c, mode, guarded)) {
            Some(cmd) => {
                let run = self.run_in_terminal(id, index, cmd, false);
                Task::batch([run, self.agent_focus(id)])
            }
            None => Task::none(),
        }
    }

    /// Type `cmd` into the tab's terminal and watch it until the prompt is back. The command
    /// is recorded on turn `index`, where it replaces its ▶ card with a progress line.
    pub(super) fn run_in_terminal(&mut self, id: TabId, index: usize, cmd: String, manual: bool) -> Task<Message> {
        let timeout = AGENT_TIMEOUT;
        let Some(Tab { phase: Phase::Live(s), exited: false, chat, metas, next_seq, .. }) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return Task::none();
        };
        if chat.is_working() || index >= chat.turns.len() {
            return Task::none(); // one at a time: the terminal is busy
        }
        let term = s.term().clone();
        let prompt = coshell_term::logical_lines(&term, 4).pop().unwrap_or_default();
        let bracketed = term.lock().mode().contains(coshell_term::alacritty_terminal::term::TermMode::BRACKETED_PASTE);
        let Some(bytes) = assist::run_bytes(&cmd, bracketed) else { return Task::none() };
        let execs = &mut chat.turns[index].execs;
        let exec = |state, sent, seq| Exec { cmd: cmd.clone(), state, sent, open: false, manual, seq };
        let mut note = || {
            metas.push(crate::blocks::Meta { seq: *next_seq, ..crate::blocks::Meta::new(&cmd, crate::blocks::Source::Ai) });
            *next_seq += 1;
            Some(*next_seq - 1)
        };
        if !assist::looks_like_prompt(&prompt) {
            if manual {
                // The user asked for it: type it, even if this prompt is not one we can read.
                s.write(&bytes);
                execs.push(exec(ExecState::Typed, true, note()));
            } else {
                // Never type into a running program or over a half-typed line on its own.
                execs.push(Exec { open: true, ..exec(ExecState::Failed(tr("터미널이 다른 작업 중이라 실행하지 못했어요").into()), true, None) });
            }
            return Task::none();
        }
        s.write(&bytes);
        execs.push(exec(ExecState::Running, false, note()));
        let (task, handle) = Task::perform(watch_screen(term, prompt, cmd, timeout), move |r| Message::AgentDone(id, r)).abortable();
        chat.working = Some(handle);
        task
    }

    /// Result is in: show it and pass it on, in every mode (in manual mode the ▶ press was the OK).
    pub(super) fn agent_done(&mut self, id: TabId, r: Result<ScreenRun, String>) -> Task<Message> {
        let waited = AGENT_TIMEOUT;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        tab.chat.working = None;
        let Some(exec) = tab.chat.turns.iter_mut().rev().flat_map(|t| t.execs.iter_mut().rev()).find(|e| e.state == ExecState::Running) else {
            return Task::none();
        };
        exec.state = match r {
            Ok(run) => {
                let mut text = assist::clean_output(run.text.as_bytes(), false);
                if !run.finished {
                    text.push_str(&tf("\n… ({0}초가 지나도 아직 실행 중)", &[&waited.as_secs()]));
                }
                let (output, secrets) = coshell_ai::redact::mask(&text);
                ExecState::Done { output, secrets }
            }
            Err(e) => ExecState::Failed(e),
        };
        self.agent_send(id)
    }

    /// Feed the last command result to the model and let it continue.
    pub(super) fn agent_send(&mut self, id: TabId) -> Task<Message> {
        let agent = self.mode_of(id);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        let target = crate::ui_ai::target_label(tab);
        let anchor = tab.next_seq;
        let chat = &mut tab.chat;
        if chat.is_working() {
            return Task::none();
        }
        let Some(exec) = chat
            .turns
            .iter_mut()
            .rev()
            .flat_map(|t| t.execs.iter_mut().rev())
            .find(|e| !e.sent && matches!(e.state, ExecState::Done { .. } | ExecState::Failed(_)))
        else {
            return Task::none();
        };
        exec.sent = true;
        let sent = match &exec.state {
            ExecState::Done { output, .. } => assist::command_result(&exec.cmd, output),
            // It was typed (one that could not be typed never gets here): saying it did not run
            // would have a changing command run twice.
            ExecState::Failed(e) => assist::command_result(&exec.cmd, &format!("[ran, but its output could not be read ({e}). Do not run it again; check its effect with a read-only command.]")),
            ExecState::Running | ExecState::Typed => unreachable!("filtered above"),
        };
        chat.turns.push(Turn {
            role: Role::User,
            text: String::new(),
            sent,
            attachment: None,
            stopped: false,
            execs: Vec::new(),
            hidden: true,
            anchor,
        });
        self.ai.retry(id, chat, &target, agent, anchor)
    }

    pub(super) fn chat_mut(&mut self, id: TabId) -> Option<&mut Chat> {
        self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.chat)
    }

    pub(super) fn update_ai(&mut self, message: Message) -> Task<Message> {
        match message {
            // ⌘L: the conversation over the active tab's terminal, opened or closed.
            Message::AskToggle => {
                let Some(id) = self.active else { return Task::none() };
                // Over the server page the conversation is out of sight: show it, open already or not.
                if std::mem::take(&mut self.host_view) {
                    return self.open_chat(id);
                }
                if self.ask.as_ref().is_some_and(|(t, _)| *t == id) { self.update(Message::AskCancel) } else { self.open_chat(id) }
            }
            Message::AiPickMenu(which) => {
                self.pick_menu = which;
                Task::none()
            }
            Message::AiProfile(pid) => {
                self.pick_menu = None;
                if let Some(e) = self.ai.set_active(&pid) {
                    self.notice = Some(e);
                }
                // Picked in the status bar: the keyboard goes back where it was.
                self.focus_terminal()
            }
            Message::AiStop(id) => {
                if let Some(tab) = self.tab_mut(id) {
                    // A command the assistant typed is still going: stopping means stopping it too.
                    // A shell back at its prompt is left alone: what is typed there now is the user's.
                    if tab.chat.running_exec()
                        && !tab.exited
                        && let Phase::Live(s) = &tab.phase
                        && !coshell_term::logical_lines(s.term(), 1).pop().is_some_and(|l| assist::looks_like_prompt(&l))
                    {
                        s.write(b"\x03");
                    }
                    tab.chat.stop();
                }
                if self.active == Some(id) { self.focus_terminal() } else { Task::none() }
            }
            Message::AiEvent(id, item) => {
                let mut finished = false;
                if let Some(c) = self.chat_mut(id) {
                    match item {
                        Ok(StreamEvent::Delta(t)) => {
                            if let Some(turn) = c.turns.last_mut().filter(|t| t.role == Role::Assistant) {
                                turn.text.push_str(&t);
                            }
                        }
                        Ok(StreamEvent::Done { stop_reason }) => {
                            c.working = None;
                            let cut = matches!(stop_reason.as_deref(), Some("max_tokens" | "length"));
                            if cut {
                                c.error = Some(tr("응답이 길이 제한에서 잘렸습니다").into());
                            }
                            finished = !cut;
                        }
                        Err(e) => {
                            c.working = None;
                            if c.turns.last().is_some_and(|t| t.role == Role::Assistant && t.text.is_empty()) {
                                c.turns.pop();
                            }
                            c.error = Some(e.to_string());
                        }
                    }
                }
                if finished { self.agent_step(id) } else { Task::none() }
            }
            Message::AiAttach(id) => {
                self.attach_output(id);
                self.open_chat(id)
            }
            Message::AiDetach(id) => {
                if let Some(c) = self.chat_mut(id) {
                    c.attachment = None;
                }
                Task::none()
            }
            Message::AiNewChat(id) => {
                if let Some(c) = self.chat_mut(id) {
                    c.stop();
                    *c = Chat::default();
                }
                self.open_chat(id)
            }
            Message::AiRetry(id) => {
                let mode = self.mode_of(id);
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
                let target = crate::ui_ai::target_label(tab);
                self.ai.retry(id, &mut tab.chat, &target, mode, tab.next_seq)
            }
            Message::AiSuggest(id, text) => {
                if let Some(c) = self.chat_mut(id) {
                    c.draft = text_editor::Content::with_text(&text);
                }
                if self.attach_confirm.is_some() {
                    // Waiting for a look at the output first: the question waits in the chat's field.
                    self.ask = Some((id, format!("#{text}")));
                    self.ask_joined = false;
                    return Task::none();
                }
                self.ai_send(id)
            }
            Message::AttachConfirm => {
                let Some((id, a)) = self.attach_confirm.take() else { return Task::none() };
                if let Some(c) = self.chat_mut(id) {
                    c.attachment = Some(a);
                }
                self.open_chat(id)
            }
            Message::AttachCancel => {
                self.attach_confirm = None;
                Task::none()
            }
            // Copied to be pasted: nothing that presses a key.
            Message::AiCopy(text) => iced::clipboard::write(text.replace(|c: char| c.is_control() && !matches!(c, '\n' | '\t'), "")),
            Message::AgentDone(id, r) => {
                let next = self.agent_done(id, r);
                // The dock is the question dock again, if that is what was open.
                let focus = if self.ask.as_ref().is_some_and(|(t, _)| *t == id) { self.agent_focus(id) } else { Task::none() };
                Task::batch([next, focus])
            }
            Message::AgentToggle(id, i, j) => {
                if let Some(e) = self.chat_mut(id).and_then(|c| c.turns.get_mut(i)).and_then(|t| t.execs.get_mut(j)) {
                    e.open = !e.open;
                }
                Task::none()
            }
            Message::AiMode(id, mode) => {
                self.pick_menu = None;
                match mode {
                    assist::Agent::Manual => {
                        // Manual is for the whole app: no tab keeps a full allow that would come back
                        // unseen when auto is switched on again.
                        self.settings.ai_auto = false;
                        self.tabs.iter_mut().for_each(|t| t.full_allow = false);
                    }
                    assist::Agent::Auto => {
                        self.settings.ai_auto = true;
                        if let Some(t) = self.tab_mut(id) {
                            t.full_allow = false;
                        }
                    }
                    // Only after the risks were read.
                    assist::Agent::Full => {
                        if self.tabs.iter().any(|t| t.id == id && !t.full_allow) {
                            self.full_confirm = Some(id);
                        }
                        return Task::none();
                    }
                }
                self.state_dirty = true;
                // Picked in the status bar: the keyboard goes back where it was.
                self.focus_terminal()
            }
            Message::FullAllowConfirm => {
                if let Some(t) = self.full_confirm.take().and_then(|id| self.tab_mut(id)) {
                    t.full_allow = true;
                    self.settings.ai_auto = true;
                    self.state_dirty = true;
                }
                self.focus_terminal()
            }
            Message::FullAllowCancel => {
                self.full_confirm = None;
                self.focus_terminal()
            }
            Message::AiRun(id, index, cmd) => {
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
                if assist::run_needs_confirm(&cmd, tab.env == Env::Prod && self.prod_guard) && tab.chat.run_confirm.as_deref() != Some(cmd.as_str()) {
                    tab.chat.run_confirm = Some(cmd);
                    return Task::none();
                }
                tab.chat.run_confirm = None;
                let run = self.run_in_terminal(id, index, cmd, true);
                Task::batch([run, self.focus_terminal()])
            }
            Message::AiSettingsOpen => {
                self.pick_menu = None;
                self.open_settings(SettingsTab::Ai);
                Task::none()
            }
            Message::AiSettingsSaveKey => {
                self.ai.save_key();
                Task::none()
            }
            Message::AiSettingsDeleteKey => {
                self.ai.delete_key();
                Task::none()
            }
            Message::AiSettingsAdd => {
                self.ai.add_profile();
                Task::none()
            }
            Message::AiSettingsRemove => {
                self.ai.remove_profile();
                Task::none()
            }
            Message::AiSettingsFetch(test_only) => self.ai.fetch_models(test_only),
            m => {
                // A save error is about the old input; editing clears it.
                if let Some(d) = &mut self.settings_draft {
                    d.error = None;
                }
                if let Some(s) = &mut self.ai.settings {
                    match m {
                        Message::AiSettingsSelect(i) if i < s.draft.profiles.len() => {
                            s.selected = i;
                            s.models.clear();
                            s.status = None;
                            s.key_input = zeroize::Zeroizing::new(String::new());
                            s.reload_adv();
                        }
                        Message::AiSettingsAdvanced => s.advanced_open = !s.advanced_open,
                        Message::AiSettingsAuth(a) => {
                            s.profile_mut().advanced.auth = a;
                            s.apply_adv();
                        }
                        Message::AiSettingsAdv(f, v) => {
                            let a = &mut s.profile_mut().advanced;
                            match f {
                                AdvField::ChatPath => a.chat_path = v,
                                AdvField::ModelsPath => a.models_path = v,
                                AdvField::AuthHeader => a.auth_header = v,
                                AdvField::AnthropicVersion => a.anthropic_version = v,
                                AdvField::MaxTokens => s.adv.max_tokens = v,
                                AdvField::Temperature => s.adv.temperature = v,
                            }
                            s.apply_adv();
                        }
                        Message::AiSettingsHeaders(act) => {
                            s.adv.headers.perform(act);
                            s.apply_adv();
                        }
                        Message::AiSettingsExtra(act) => {
                            s.adv.extra.perform(act);
                            s.apply_adv();
                        }
                        Message::AiSettingsName(v) => s.profile_mut().name = v,
                        Message::AiSettingsBase(v) => s.profile_mut().base_url = v,
                        Message::AiSettingsModel(v) => s.profile_mut().model = v,
                        Message::AiSettingsTypeModel => {
                            s.models.clear();
                            s.status = None;
                        }
                        Message::AiSettingsKey(v) => s.key_input = zeroize::Zeroizing::new(v),
                        Message::AiSettingsUse => s.draft.active = s.profile().id.clone(),
                        Message::AiSettingsFormat(f) => {
                            let p = s.profile_mut();
                            if p.base_url.trim().is_empty() || p.base_url == p.format.default_base() {
                                p.base_url = f.default_base().into();
                            }
                            p.format = f;
                            s.models.clear();
                        }
                        Message::AiModels(test_only, r) => {
                            s.busy = false;
                            s.status = Some(match r {
                                Ok(ids) if test_only => Ok(tf("연결됨 · 모델 {0}개", &[&ids.len()])),
                                Ok(ids) => {
                                    let n = ids.len();
                                    s.models = ids;
                                    Ok(tf("모델 {0}개를 불러왔습니다", &[&n]))
                                }
                                Err(e) => Err(e),
                            });
                        }
                        _ => {}
                    }
                }
                Task::none()
            }
        }
    }
}

/// A command the assistant typed into the user's terminal, as it appeared on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenRun {
    pub text: String,
    /// The shell came back to a prompt (otherwise it was still running at the time limit).
    pub finished: bool,
}

/// Watch the terminal until `cmd` (typed at `prompt`) is done: its output has stopped
/// changing and a prompt is back. Gives up at `timeout` with what is on screen so far.
pub(crate) async fn watch_screen(term: coshell_term::SharedTerm, prompt: String, cmd: String, timeout: Duration) -> Result<ScreenRun, String> {
    let start = std::time::Instant::now();
    let mut last: Option<String> = None;
    loop {
        tokio::time::sleep(AGENT_POLL).await;
        let lines = coshell_term::logical_lines(&term, AGENT_WATCH_ROWS);
        match assist::screen_output(&lines, &prompt, &cmd) {
            // Same result twice in a row: it is not still printing.
            Some((text, true)) if last.as_deref() == Some(text.as_str()) => return Ok(ScreenRun { text, finished: true }),
            Some((text, true)) => last = Some(text),
            Some((text, false)) if start.elapsed() >= timeout => return Ok(ScreenRun { text, finished: false }),
            None if start.elapsed() >= timeout => return Err(tr("터미널에서 명령을 찾지 못했습니다").into()),
            // Its echo is nowhere (it cleared the screen, or printed more than is watched) and the
            // shell is waiting again: it is over, and nothing more will be read of it.
            None if start.elapsed() >= AGENT_LOST && lines.last().is_some_and(|l| assist::looks_like_prompt(l)) => {
                return Err(tr("터미널에서 명령을 찾지 못했습니다").into());
            }
            _ => last = None,
        }
    }
}
