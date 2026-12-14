//! Port tunnels: the ones a session has open, and the form that adds one.

use super::*;

impl CoShell {
    pub(super) fn tunnel_mut(&mut self, tab: TabId, entry: u64) -> Option<&mut TunnelEntry> {
        self.tabs.iter_mut().find(|t| t.id == tab)?.tunnels.iter_mut().find(|e| e.id == entry)
    }

    /// Add a tunnel entry and start it.
    pub(super) fn start_tunnel(&mut self, id: TabId, spec: ForwardSpec, auto_port: bool) -> Task<Message> {
        self.tunnel_seq += 1;
        let entry = self.tunnel_seq;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
        tab.tunnels.push(TunnelEntry { id: entry, spec, auto_port, state: TunnelState::Stopped });
        self.launch_tunnel(id, entry)
    }

    /// (Re)start an existing entry; a busy auto port falls back to a free one.
    pub(super) fn launch_tunnel(&mut self, id: TabId, entry: u64) -> Task<Message> {
        let Some(conn) = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.conn.clone()) else { return Task::none() };
        let Some(e) = self.tunnel_mut(id, entry) else { return Task::none() };
        if matches!(e.state, TunnelState::Running(_) | TunnelState::Starting) {
            return Task::none();
        }
        e.state = TunnelState::Starting;
        let (spec, auto) = (e.spec.clone(), e.auto_port);
        Task::perform(
            async move {
                let r = if auto { conn.start_forward_auto(spec).await } else { conn.start_forward(spec).await };
                r.map_err(|e| e.to_string())
            },
            move |r| Message::TunnelStarted(id, entry, Once::new(r)),
        )
    }

    /// Whether the active tab's host can store tunnels (CoShell-defined hosts only).
    pub fn can_persist_tunnels(&self) -> bool {
        self.active_tab()
            .and_then(|t| t.alias.as_deref())
            .and_then(|a| self.host_store.get(a))
            .is_some_and(HostDef::is_definition)
    }

    /// The server editor (a modal) has its own tunnel form; otherwise it is the popover's.
    pub(super) fn tunnel_form_mut(&mut self) -> &mut TunnelForm {
        match &mut self.editor {
            Some(ed) => &mut ed.tunnel,
            None => &mut self.tunnel_form,
        }
    }

    /// Adds the editor's tunnel form to the host's auto-tunnels.
    pub(super) fn add_editor_tunnel(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        match form_spec(&ed.tunnel) {
            Ok((spec, _)) => {
                let f = forward_string(&spec);
                if !ed.def.forwards.contains(&f) {
                    ed.def.forwards.push(f);
                }
                ed.tunnel = TunnelForm { kind: ed.tunnel.kind, ..TunnelForm::default() };
            }
            Err(e) => ed.tunnel.error = Some(e),
        }
    }

    pub(super) fn add_tunnel(&mut self) -> Task<Message> {
        let Some(id) = self.active.filter(|_| self.active_tab().is_some_and(|t| t.conn.is_some())) else {
            self.tunnel_form.error = Some(tr("연결된 SSH 세션이 없습니다").into());
            return Task::none();
        };
        let (spec, auto) = match form_spec(&self.tunnel_form) {
            Ok(x) => x,
            Err(e) => {
                self.tunnel_form.error = Some(e);
                return Task::none();
            }
        };
        let persist = self.tunnel_form.persist && self.can_persist_tunnels();
        self.tunnel_form = TunnelForm { kind: self.tunnel_form.kind, persist: self.tunnel_form.persist, ..TunnelForm::default() };
        let mut tasks = vec![self.start_tunnel(id, spec.clone(), auto)];
        if persist
            && let Some(alias) = self.active_tab().and_then(|t| t.alias.clone())
            && let Some(mut def) = self.host_store.get(&alias).cloned()
        {
            let f = forward_string(&spec);
            if !def.forwards.contains(&f) {
                def.forwards.push(f);
                self.host_store.upsert(Some(&alias), def);
                tasks.push(self.persist_hosts(None));
            }
        }
        Task::batch(tasks)
    }
}
