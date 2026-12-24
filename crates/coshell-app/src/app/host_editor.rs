//! The server editor: opening, editing, validating and saving a server, and its stored password.

use super::*;

impl CoShell {
    pub(super) fn open_editor(&mut self, alias: Option<String>) -> Task<Message> {
        self.palette = None;
        self.refresh_keys();
        let external = alias.as_deref().and_then(|a| self.user_config_entry(a));
        let def = match &alias {
            Some(a) => self.host_store.get(a).cloned().unwrap_or(HostDef { alias: a.clone(), ..HostDef::default() }),
            None => HostDef::default(),
        };
        let port = def.port.map(|p| p.to_string()).unwrap_or_default();
        let jumps = split_jumps(def.proxy_jump.as_deref());
        let saved_password =
            alias.as_deref().and_then(|a| self.password_key_of(a)).filter(|k| self.passwords.get(k).is_some());
        self.editor = Some(HostEditor {
            original: alias,
            def,
            external,
            port,
            tunnel: TunnelForm::default(),
            tab: HostTab::default(),
            jumps,
            error: None,
            password: Zeroizing::default(),
            saved_password,
            forget_password: false,
            confirm_delete: false,
        });
        Task::none()
    }

    pub(super) fn update_editor(&mut self, m: Message) -> Task<Message> {
        let Some(ed) = &mut self.editor else { return Task::none() };
        let opt = |v: String| (!v.trim().is_empty()).then(|| v.trim().to_string());
        match m {
            Message::HostEditorClose => self.editor = None,
            Message::HostEnv(e) => ed.def.env = e,
            Message::HostField(f, v) => match f {
                HostField::Name => ed.def.name = (!v.trim().is_empty()).then_some(v),
                HostField::Group => ed.def.group = (!v.trim().is_empty()).then_some(v),
                HostField::HostName => ed.def.hostname = opt(v),
                HostField::User => ed.def.user = opt(v),
                HostField::Port => ed.port = v,
                HostField::Identity => ed.def.identity_file = opt(v),
                HostField::Password => ed.password = Zeroizing::new(v),
            },
            Message::HostForgetPassword => {
                ed.forget_password = true;
                ed.password = Zeroizing::default();
            }
            Message::HostGroupPick(g) => ed.def.group = Some(g),
            Message::HostTab(t) => ed.tab = t,
            Message::HostForwardRemove(i) if i < ed.def.forwards.len() => {
                ed.def.forwards.remove(i);
            }
            Message::HostJumpPick(i, alias) if i <= ed.jumps.len() => {
                if i == ed.jumps.len() {
                    ed.jumps.push(alias);
                } else {
                    ed.jumps[i] = alias;
                }
                ed.sync_jumps();
            }
            Message::HostJumpAdd(i) if i < ed.jumps.len() => ed.jumps.insert(i + 1, String::new()),
            Message::HostJumpRemove(i) if i < ed.jumps.len() => {
                ed.jumps.remove(i);
                ed.sync_jumps();
            }
            Message::HostDeleteAsk => ed.confirm_delete = true,
            Message::HostDelete => {
                if let Some(a) = ed.original.clone() {
                    self.editor = None;
                    return self.delete_host(&a);
                }
            }
            Message::HostSave(connect) => return self.save_editor(connect),
            _ => {}
        }
        Task::none()
    }

    /// Removes a saved server, and its password once no other server uses it.
    pub(super) fn delete_host(&mut self, alias: &str) -> Task<Message> {
        let key = self.password_key_of(alias);
        self.host_store.remove(alias);
        let task = self.persist_hosts(None);
        if let Some(k) = key {
            self.drop_password_if_unused(&k);
        }
        task
    }

    pub(super) fn save_editor(&mut self, connect: bool) -> Task<Message> {
        let Some(mut ed) = self.editor.take() else { return Task::none() };
        match self.validated_def(&mut ed) {
            Ok(def) => {
                let alias = def.alias.clone();
                self.host_store.upsert(ed.original.as_deref(), def);
                // Before persist_hosts: "save and connect" must see the new password.
                self.rebuild_config();
                self.store_password(&ed, &alias);
                // Retag open tabs of this host.
                let env = self.host_store.env_of(&alias);
                let display = self.display_of(&alias);
                for t in self.tabs.iter_mut().filter(|t| t.name == alias || t.name == display) {
                    t.env = env;
                }
                self.persist_hosts(connect.then_some(alias))
            }
            Err(e) => {
                ed.error = Some(e);
                self.editor = Some(ed);
                Task::none()
            }
        }
    }

    /// Keychain account of the password for `alias` (its target server).
    pub(super) fn password_key_of(&self, alias: &str) -> Option<String> {
        self.config.resolve(alias, &self.user).ok()?.last().map(conn::password_key)
    }

    /// Apply the editor's password changes for the (already saved) `alias`.
    /// A changed address/user/port moves the saved password along.
    pub(super) fn store_password(&mut self, ed: &HostEditor, alias: &str) {
        let new_key = self.password_key_of(alias);
        let old_key = ed.saved_password.as_deref();
        let result = match (&new_key, old_key) {
            _ if ed.forget_password && ed.password.is_empty() => old_key.map_or(Ok(()), |k| self.passwords.delete(k)),
            (Some(new), _) if !ed.password.is_empty() => self.passwords.set(new, &ed.password),
            // Not given out is not "none": the old one must not be deleted then.
            (Some(new), Some(old)) if new != old => match self.passwords.read(old) {
                Ok(Some(pw)) => self.passwords.set(new, &pw),
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            },
            (None, _) if !ed.password.is_empty() => Err(tr("서버 주소를 확인할 수 없습니다").into()),
            _ => Ok(()),
        };
        match result {
            Ok(()) => {
                if let Some(old) = old_key
                    && Some(old) != new_key.as_deref()
                {
                    self.drop_password_if_unused(old);
                }
            }
            Err(e) => self.notice = Some(tf("비밀번호를 키체인에 저장하지 못했습니다: {0}", &[&e])),
        }
    }

    /// Delete a saved password no remaining server points to.
    pub(super) fn drop_password_if_unused(&mut self, key: &str) {
        let in_use = self.hosts.iter().any(|h| self.password_key_of(&h.alias).as_deref() == Some(key));
        if !in_use && let Err(e) = self.passwords.delete(key) {
            self.notice = Some(tf("키체인에서 비밀번호를 지우지 못했습니다: {0}", &[&e]));
        }
    }

    pub(super) fn validated_def(&self, ed: &mut HostEditor) -> Result<HostDef, String> {
        let mut def = ed.def.clone();
        def.name = def.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
        def.group = def.group.map(|g| g.trim().to_string()).filter(|g| !g.is_empty());
        if ed.external.is_some() {
            // ~/.ssh/config host: only the tag, name and group are ours.
            def = HostDef { alias: def.alias, env: def.env, name: def.name, group: def.group, ..HostDef::default() };
        } else {
            if def.alias.is_empty() {
                def.alias = self.unique_alias(def.name.as_deref().or(def.hostname.as_deref()).unwrap_or(""), ed.original.as_deref());
            }
            def.port = match ed.port.trim() {
                "" => None,
                p => Some(p.parse::<u16>().map_err(|_| tr("포트는 1–65535 사이의 숫자로 입력하세요").to_string())?),
            };
            if def.hostname.is_none() {
                return Err(tr("주소를 입력하세요").into());
            }
        }
        def.validate()?;
        Ok(def)
    }

    /// Slug of `base`, made unique among known aliases (`name`, `name-2`, …).
    pub(super) fn unique_alias(&self, base: &str, original: Option<&str>) -> String {
        let slug = slugify(base);
        let slug = if slug.is_empty() { "host".to_string() } else { slug };
        let taken = |a: &str| Some(a) != original && (self.config.aliases().iter().any(|x| x == a) || self.host_store.get(a).is_some());
        (1..).map(|n| if n == 1 { slug.clone() } else { format!("{slug}-{n}") }).find(|a| !taken(a)).expect("unbounded")
    }

    pub(super) fn persist_hosts(&mut self, connect: Option<String>) -> Task<Message> {
        match &self.hosts_path {
            Some(p) => {
                if let Err(e) = self.host_store.save(p) {
                    self.notice = Some(tf("hosts.toml 저장 실패: {0}", &[&e]));
                }
            }
            None => self.notice = Some(tr("HOME 폴더를 찾을 수 없어 서버를 저장하지 못했습니다").into()),
        }
        self.rebuild_config();
        match connect {
            Some(a) => self.connect_alias(&a),
            None => Task::none(),
        }
    }
}
