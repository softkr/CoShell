//! Settings: applying them to open sessions, the settings dialog, and importing SSH keys.

use super::*;

impl CoShell {
    /// Push the current settings into the font and every open session.
    pub(super) fn apply_settings(&mut self) {
        // The language is process-wide; tests run in parallel and stay on the source language.
        #[cfg(not(test))]
        crate::i18n::set(crate::i18n::resolve(self.settings.language));
        // So is the appearance: a light colour scheme turns the whole app light, not only the terminal.
        #[cfg(not(test))]
        crate::theme::set_light(self.settings.scheme == settings::Scheme::Light);
        crate::fonts::set_code(&self.settings.font_family, self.settings.font_size);
        for tab in &self.tabs {
            if let Phase::Live(s) = &tab.phase {
                self.configure_session(s);
            }
        }
    }

    pub(super) fn configure_session(&self, s: &Session) {
        s.configure(self.settings.scrollback, cursor_shape(self.settings.cursor));
    }

    pub(super) fn persist_settings(&mut self) {
        self.state_dirty = false;
        if let Some(p) = &self.settings_path
            && let Err(e) = self.settings.save(p)
        {
            self.notice = Some(tf("설정 저장 실패: {0}", &[&e]));
        }
    }

    pub(super) fn open_settings(&mut self, tab: SettingsTab) {
        self.palette = None;
        self.ai.settings = None;
        self.settings_draft = Some(SettingsDraft {
            tab: SettingsTab::General,
            term_tab: TermTab::default(),
            s: self.settings.clone(),
            scrollback: self.settings.scrollback.to_string(),
            attach_lines: self.settings.ai_attach_lines.to_string(),
            fonts: None,
            error: None,
        });
        self.settings_tab(tab);
    }

    /// The AI page edits its own draft; it is loaded the first time the page is shown.
    pub(super) fn settings_tab(&mut self, tab: SettingsTab) {
        let Some(d) = &mut self.settings_draft else { return };
        d.tab = tab;
        if tab == SettingsTab::Keys {
            self.refresh_keys();
        }
        if tab == SettingsTab::Ai && self.ai.settings.is_none() {
            self.ai.open_settings();
        }
    }

    /// ↑ and ↓ in the list of fonts: the next one is chosen, and the sample drawn in it.
    pub(super) fn step_font(&mut self, by: isize) -> Task<Message> {
        let Some(d) = &mut self.settings_draft else { return Task::none() };
        let shown = crate::ui_settings::fonts_listed(d.fonts.as_deref().unwrap_or_default());
        let at = shown.iter().position(|f| f.name == d.s.font_family);
        let to = at.map_or(0, |i| i.saturating_add_signed(by).min(shown.len().saturating_sub(1)));
        if let Some(f) = shown.get(to) {
            d.s.font_family = f.name.to_string();
        }
        self.show_font()
    }

    /// Scroll the list of fonts to the chosen one.
    pub(super) fn show_font(&self) -> Task<Message> {
        let Some(d) = &self.settings_draft else { return Task::none() };
        let at = crate::ui_settings::fonts_listed(d.fonts.as_deref().unwrap_or_default()).iter().position(|f| f.name == d.s.font_family);
        let y = at.map_or(0.0, |i| (i as f32 - 2.0).max(0.0) * crate::ui_settings::FONT_ROW_H);
        iced::widget::operation::scroll_to(crate::app::FONT_LIST, iced::widget::scrollable::AbsoluteOffset { x: 0.0, y })
    }

    pub(super) fn close_settings(&mut self) {
        self.settings_draft = None;
        self.ai.settings = None;
        self.key_import = None;
        self.key_delete = None;
        self.reset_backup();
    }

    /// Imported keys live next to hosts.toml.
    pub(super) fn keys_dir(&self) -> Option<PathBuf> {
        self.hosts_path.as_deref().and_then(Path::parent).map(|d| d.join("keys"))
    }

    pub(crate) fn refresh_keys(&mut self) {
        self.keys = crate::keys::discover(&self.home, self.keys_dir().as_deref());
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub(super) fn update_key_import(&mut self, m: Message) -> Task<Message> {
        let Some(k) = &mut self.key_import else { return Task::none() };
        k.error = None;
        match m {
            Message::KeyImportName(v) => k.name = v,
            Message::KeyImportPassphrase(v) => k.passphrase = Zeroizing::new(v),
            Message::KeyImportNote(v) => k.note = v,
            Message::KeyImportPrivate(a) => {
                k.private.perform(a);
                let text = k.private.text();
                k.info = (!text.trim().is_empty()).then(|| coshell_ssh::keys::inspect(&text));
            }
            Message::KeyImportBrowse => {
                let start = self.home.join(".ssh");
                return Task::perform(
                    async move {
                        let f = rfd::AsyncFileDialog::new().set_directory(start).pick_file().await?;
                        let text = std::fs::read_to_string(f.path()).ok()?;
                        Some((f.file_name(), text))
                    },
                    Message::KeyImportLoaded,
                );
            }
            Message::KeyImportLoaded(Some((file, text))) => {
                if k.name.trim().is_empty() {
                    k.name = file;
                }
                k.private = text_editor::Content::with_text(text.trim());
                k.info = Some(coshell_ssh::keys::inspect(&text));
            }
            Message::KeyImportSave => self.save_key_import(),
            _ => {}
        }
        Task::none()
    }

    pub(super) fn save_key_import(&mut self) {
        let dir = self.keys_dir();
        let Some(k) = &mut self.key_import else { return };
        let text = k.private.text();
        let info = match coshell_ssh::keys::inspect(&text) {
            Ok(i) => i,
            Err(e) => {
                k.error = Some(e);
                return;
            }
        };
        if !k.passphrase.is_empty()
            && let Err(e) = coshell_ssh::keys::check_passphrase(&text, &k.passphrase)
        {
            k.error = Some(e);
            return;
        }
        let Some(dir) = dir else {
            k.error = Some(tr("HOME 폴더를 찾을 수 없어 키를 저장하지 못했습니다").into());
            return;
        };
        let path = match crate::keys::save(&dir, &k.name, &text, info.public.as_deref(), &k.note) {
            Ok(p) => p,
            Err(e) => {
                k.error = Some(e);
                return;
            }
        };
        if !k.passphrase.is_empty()
            && let Err(e) = self.passwords.set(&conn::passphrase_key(&path), &k.passphrase)
        {
            self.notice = Some(tf("키 암호를 키체인에 저장하지 못했습니다: {0}", &[&e]));
        }
        self.key_import = None;
        self.refresh_keys();
    }

    pub(super) fn save_settings(&mut self) {
        let ai_check = self.ai.check_settings();
        let Some(d) = &mut self.settings_draft else { return };
        if let Err(e) = ai_check {
            d.error = Some(e);
            d.tab = SettingsTab::Ai;
            return;
        }
        // A bad number: shown with the page (and tab) it is on.
        let scrollback = match number_in(tr("스크롤백 줄 수"), &d.scrollback, settings::SCROLLBACK_MIN, settings::SCROLLBACK_MAX) {
            Ok(n) => n,
            Err(e) => {
                d.error = Some(e);
                (d.tab, d.term_tab) = (SettingsTab::Terminal, TermTab::Scrolling);
                return;
            }
        };
        let attach_lines = match number_in(tr("AI 첨부 줄 수"), &d.attach_lines, settings::ATTACH_LINES_MIN, settings::ATTACH_LINES_MAX) {
            Ok(n) => n,
            Err(e) => {
                d.error = Some(e);
                d.tab = SettingsTab::General;
                return;
            }
        };
        // Remembered state is not edited in the dialog; keep what is current.
        let next = Settings {
            scrollback,
            ai_attach_lines: attach_lines,
            window: self.settings.window,
            ai_auto: self.settings.ai_auto,
            ..d.s.clone()
        };
        self.settings = next.sanitize();
        self.settings_draft = None;
        self.reset_backup();
        self.apply_settings();
        self.persist_settings();
        if let Err(e) = self.ai.save_settings() {
            self.notice = Some(tf("AI 설정 저장 실패: {0}", &[&e]));
        }
    }

    pub(super) fn update_settings(&mut self, m: Message) {
        let Some(d) = &mut self.settings_draft else { return };
        d.error = None;
        match m {
            Message::SettingsFontSize(step) => {
                d.s.font_size = (d.s.font_size + f32::from(step)).clamp(settings::FONT_SIZE_MIN, settings::FONT_SIZE_MAX)
            }
            Message::SettingsLanguage(v) => d.s.language = v,
            Message::SettingsFontFamily(v) => d.s.font_family = v,
            Message::SettingsFontQuery(q) => d.fonts = Some(q),
            // Enter in the search: the one in use if it is listed, else the first found.
            Message::SettingsFontDone => {
                let shown = crate::ui_settings::fonts_listed(d.fonts.as_deref().unwrap_or_default());
                if !shown.iter().any(|f| f.name == d.s.font_family)
                    && let Some(f) = shown.first()
                {
                    d.s.font_family = f.name.to_string();
                }
                d.fonts = None;
            }
            Message::SettingsScheme(v) => d.s.scheme = v,
            Message::SettingsCursor(v) => d.s.cursor = v,
            Message::SettingsScrollback(v) => d.scrollback = v,
            Message::SettingsAttachLines(v) => d.attach_lines = v,
            Message::SettingsScrollbackStep(dir) => {
                d.scrollback = step_number(&d.scrollback, dir, settings::SCROLLBACK_STEP, settings::SCROLLBACK_MIN, settings::SCROLLBACK_MAX, settings::SCROLLBACK_DEFAULT)
            }
            Message::SettingsAttachLinesStep(dir) => {
                d.attach_lines =
                    step_number(&d.attach_lines, dir, settings::ATTACH_LINES_STEP, settings::ATTACH_LINES_MIN, settings::ATTACH_LINES_MAX, settings::ATTACH_LINES_DEFAULT)
            }
            Message::SettingsTermTab(t) => d.term_tab = t,
            Message::SettingsOptionMeta(v) => d.s.option_as_meta = v,
            Message::SettingsUpdateCheck(v) => d.s.update_check = v,
            _ => {}
        }
    }
}
