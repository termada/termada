//! What the daemons send: replies, events and notices.

use super::*;

impl App {
    pub(super) fn handle(&mut self, event: AppEvent) {
        // Actions read the clock, such as Undo's five seconds; after a quiet
        // spell the time of the last batch is long past.
        self.view.now_ms = now_ms();
        match event {
            AppEvent::TerminalClosed => self.terminal_closed = true,
            AppEvent::Server(id, msg) => {
                if let Some(index) = self.machine_of_conn(id) {
                    self.server(index, *msg);
                }
            }
            AppEvent::Disconnected(id) => {
                let Some(index) = self.machine_of_conn(id) else {
                    return;
                };
                let machine = &self.machines[index];
                let status = match &machine.target {
                    Target::Local => "daemon restarting, reconnecting…".into(),
                    _ => format!("lost {}, reconnecting…", machine.name()),
                };
                self.lost(index, Trouble::Waiting(status));
            }
            AppEvent::Unreadable(id, reason) => {
                let Some(index) = self.machine_of_conn(id) else {
                    return;
                };
                let machine = &self.machines[index];
                let notice = match machine.conn.as_ref().map(|c| c.server.minor) {
                    Some(minor) if minor > PROTOCOL_MINOR => format!(
                        "skipped a message from {}, which runs a newer Termada",
                        machine.name()
                    ),
                    _ => format!("skipped a message from {} ({reason})", machine.name()),
                };
                self.view.toast = Some((notice, now_ms()));
            }
            AppEvent::Unreachable {
                machine: index,
                reason,
                retry_in,
            } => {
                let machine = &mut self.machines[index];
                if machine.target.is_remote() {
                    // Tried again until it answers, with nothing asked of
                    // the user meanwhile, unless they asked for this try.
                    if std::mem::take(&mut machine.asked) {
                        // On the bottom line until the next key, so a
                        // phone sees it once its switcher closes.
                        self.view.message = Some(format!(
                            "can't reach {}: {}",
                            machine.name(),
                            conn::plain_reason(&reason)
                        ));
                    }
                    machine.status = None;
                    machine.offline = Some(reason);
                } else {
                    machine.status = Some(Trouble::Error(format!(
                        "the daemon unreachable: {reason}; retrying in {} s",
                        retry_in.as_secs().max(1)
                    )));
                }
            }
            AppEvent::Ended(index, reason) => {
                let machine = &mut self.machines[index];
                machine.status = Some(Trouble::Error(format!(
                    "{}: {reason}; pair again with `termada machine pair <code>`",
                    machine.name()
                )));
                machine.ended = Some(reason);
                machine.offline = None;
            }
            AppEvent::MovedBack(index, conn, reader) => {
                // Only a connection still on ssh moves; the old one ends and
                // its reader's last word is ignored.
                let machine = &self.machines[index];
                if machine.conn.as_ref().is_some_and(|c| c.via == Via::Ssh) {
                    self.drop_conn(index);
                    self.handle(AppEvent::Connected(index, conn, reader));
                }
            }
            AppEvent::Connected(index, conn, reader) => {
                // A machine that came back may follow an install that
                // replaced this window's binary.
                if self.machines[index].seq > 0 {
                    self.check_binary();
                }
                let heard = reader.heard();
                if let Err(e) = conn::spawn_reader(reader, conn.id, self.tx.clone()) {
                    // Nothing from this connection could arrive: drop it
                    // and try again.
                    let name = self.machines[index].name();
                    self.lost(
                        index,
                        Trouble::Error(format!("cannot read from {name}: {e}; reconnecting…")),
                    );
                    return;
                }
                // A failed send can finish recording what it sent after
                // dropping the old connection. This one has heard none of it.
                self.forget_attachments(index);
                let machine = &mut self.machines[index];
                machine.current.store(conn.id, Ordering::Relaxed);
                machine.heard = heard;
                machine.last_ping = Instant::now();
                if let (Via::Ssh, Target::Link(link)) = (conn.via, &machine.target)
                    && let Err(e) = conn::spawn_move_back(
                        link.clone(),
                        index,
                        conn.id,
                        Arc::clone(&machine.current),
                        self.tx.clone(),
                    )
                {
                    let notice = format!("{} stays on ssh: {e}", machine.name());
                    self.view.toast = Some((notice, now_ms()));
                }
                // A first connection asks for a snapshot, not every event.
                let from_seq = (machine.seq > 0).then_some(machine.seq);
                let was = machine.info.as_ref().and_then(|i| i.build.clone());
                machine.info.clone_from(&conn.server.machine);
                let now = machine.info.as_ref().and_then(|i| i.build.clone());
                let switched = upgrade::switching(machine)
                    .then_some(now)
                    .flatten()
                    .filter(|now| was.as_ref() != Some(now));
                machine.conn = Some(conn);
                machine.status = None;
                machine.offline = None;
                machine.asked = false;
                // A machine back from switching builds is asked again now.
                machine.updating = None;
                machine.ready = None;
                machine.update_checked = None;
                machine.offer_checked = None;
                machine.tools_checked = None;
                // The card's questions sent before, or while it was away,
                // will get no answer: ask them again.
                let panes: Vec<PaneId> = machine.model.panes.keys().copied().collect();
                control::card_lost(&mut self.view, &panes);
                if let Some(build) = switched {
                    self.update_done(index, build);
                }
                if index == 0 {
                    self.remember_target();
                }
                self.send_to(index, &ClientMsg::Subscribe { from_seq });
                self.report_host_colors(Some(index));
            }
            AppEvent::Term(ev) => self.term_event(ev),
            AppEvent::HostGraphics(shows) => self.graphics_answer(shows),
            AppEvent::HostColor(answer) => {
                if let Some(host) = self.view.host_colors.with_reply(&answer)
                    && host != self.view.host_colors
                {
                    self.view.set_host_colors(host);
                    self.report_host_colors(None);
                }
            }
            AppEvent::NoticeClicked(pane) => {
                if self.view.model.panes.contains_key(&pane) {
                    self.view.reveal(pane);
                }
            }
            AppEvent::ToastExpired(text) => {
                if self.view.note.as_deref() == Some(text.as_str()) {
                    self.view.note = None;
                }
            }
            AppEvent::Forwarded(result) => self.forwarded(result),
            AppEvent::ClipboardImage { pane, input, found } => {
                self.clipboard_read(pane, input, found);
            }
            AppEvent::StorageDone(done) => {
                let effects = control::storage_done(&mut self.view, done);
                self.run_effects(effects);
            }
            AppEvent::MachineAdded(outcome) => self.machine_added(outcome),
            AppEvent::MachinesFound { ssh_hosts, peers } => {
                control::machines_found(&mut self.view, &ssh_hosts, &peers);
            }
        }
    }

    /// Acts on a message from machine `index`.
    pub(super) fn server(&mut self, index: usize, msg: ServerMsg) {
        match msg {
            ServerMsg::Snapshot { seq, model } => {
                // A machine reached after the first batch brings sessions the
                // notices have not seen; they are not news.
                // Its last screens' facts are older than the notices'
                // base, so its first snapshot replaces them there.
                let first = self.machines[index].seq == 0;
                if let Some(base) = &mut self.notify_base {
                    for (id, pane) in &model.panes {
                        if first || !base.panes.contains_key(id) {
                            base.panes.insert(*id, pane.clone());
                        }
                    }
                    for (id, session) in &model.sessions {
                        if first || !base.sessions.contains_key(id) {
                            base.sessions.insert(*id, session.clone());
                        }
                    }
                }
                let machine = &mut self.machines[index];
                machine.model = model;
                machine.seq = seq;
                machine.answered = true;
                self.remodel(None);
            }
            ServerMsg::Event(env) => {
                let machine = &mut self.machines[index];
                if env.seq <= machine.seq {
                    return;
                }
                machine.model.apply(&env.event);
                machine.seq = env.seq;
                self.remodel(Some(&env.event));
                let effects = control::panel_event(&mut self.view, &env.event);
                self.run_effects(effects);
            }
            ServerMsg::Frame(frame) => {
                let pane = frame.pane;
                let screen = self.view.screens.entry(pane).or_default();
                if screen.size != frame.size
                    && let Some(chat) = self.view.chats.get_mut(&pane)
                {
                    chat.hover = None;
                }
                screen.apply(frame);
            }
            ServerMsg::Reply { id, result } => {
                let after = self.pending.remove(&id).unwrap_or(After::Nothing);
                match result {
                    Ok(ReplyBody::Workspace { pane, .. })
                    | Ok(ReplyBody::Tab { pane, .. })
                    | Ok(ReplyBody::Pane { pane })
                        if matches!(
                            after,
                            After::Reveal
                                | After::RevealZoomed
                                | After::RevealFloating(..)
                                | After::RevealIn(_)
                        ) =>
                    {
                        self.reveal = Some((pane, after));
                    }
                    Ok(ReplyBody::Unarchived { pane, notes, .. }) => {
                        self.reveal = Some((pane, After::Reveal));
                        if !notes.is_empty() {
                            self.view.message = Some(notes.join("; "));
                        }
                    }
                    Ok(ReplyBody::RecoveryKey(key)) => {
                        let then = match after {
                            After::RecoveryKey(then) => then,
                            _ => None,
                        };
                        control::recovery_key(&mut self.view, key, then);
                    }
                    Ok(_) if after == After::RefreshPanel => {
                        let effects = control::refresh_panel(&mut self.view);
                        self.run_effects(effects);
                    }
                    Ok(_) => {
                        if let After::PutBackPrompt(turn) = after {
                            let effects = control::put_back_prompt(&mut self.view, turn);
                            self.run_effects(effects);
                        }
                    }
                    Err(e) => self.view.message = Some(e.to_string()),
                }
            }
            // A program's copy, here or on its machine.
            ServerMsg::Clipboard { text, .. } => self.copy(&text),
            ServerMsg::Bell { .. } => {
                let mut out = io::stdout();
                let _ = out.write_all(b"\x07");
                let _ = out.flush();
            }
            ServerMsg::QueryResult { id, result } => match self.queries.remove(&id) {
                Some(QueryFor::Briefing) => self.briefing_part(index, result),
                Some(QueryFor::Image { pane, image }) => self.image_came(pane, image, result),
                Some(what) => {
                    let effects = control::on_query(&mut self.view, what, result);
                    self.run_effects(effects);
                }
                None => {}
            },
            ServerMsg::Steer(Steer::PluginView { key, view }) => {
                // A window shows the views of the machine it opened on.
                if index == 0 {
                    match view {
                        Some(view) => self.view.plugin_views.insert(key, view),
                        None => self.view.plugin_views.remove(&key),
                    };
                }
            }
            ServerMsg::Steer(Steer::Shot { id }) => {
                if index == 0 {
                    self.write_shot(&id);
                }
            }
            ServerMsg::Steer(Steer::Prompt { id, prompt }) => {
                if self.take_active() {
                    let effects = control::open_script_prompt(&mut self.view, index, id, prompt);
                    self.run_effects(effects);
                }
            }
            ServerMsg::Steer(steer) => {
                // A paired machine's `termada detach` is for the window
                // working on that machine, not every window showing it.
                let elsewhere = index != 0 && self.focused_machine() != index;
                if steer == Steer::Detach && elsewhere {
                    return;
                }
                if let Steer::Notify { title, body } = &steer {
                    self.announce(title, body);
                } else if self.take_active() {
                    let effects = control::steer(&mut self.view, self.area, steer);
                    self.run_effects(effects);
                }
            }
            ServerMsg::Ran { id, result } => {
                if let Some((at, what)) = self.jobs.remove(&id) {
                    self.job_done(at, what, result);
                }
            }
            ServerMsg::Refused { reason } => {
                if reason.contains("took the pairing back") {
                    self.machines[index].ended = Some(reason.clone());
                }
                let machine = &mut self.machines[index];
                if !machine.answered {
                    machine.status = Some(Trouble::Error(format!("{}: {reason}", machine.name())));
                }
                self.view.message = Some(reason);
            }
            ServerMsg::Hello(_)
            | ServerMsg::Pong
            | ServerMsg::Steered { .. }
            | ServerMsg::Tunneled
            | ServerMsg::Store(_)
            | ServerMsg::PromptResult { .. } => {}
        }
    }

    /// Work after a batch of events: reveal new panes, watch the right
    /// panes at the right sizes, and mark the focused session seen.
    /// Opens a workspace where the window started when no machine holds
    /// any work, once each has sent its model or could not be reached;
    /// work on any machine settles it for good, so a window whose work is
    /// on other machines never opens one on this machine as it starts.
    pub(super) fn open_first(&mut self) {
        if self.opened_first {
            return;
        }
        if self
            .machines
            .iter()
            .any(|m| !m.model.workspace_order.is_empty())
        {
            self.opened_first = true;
            return;
        }
        let known = |m: &Machine| {
            m.answered || m.offline.is_some() || m.status.is_some() || m.ended.is_some()
        };
        if !self.machines[0].answered || !self.machines.iter().all(known) {
            return;
        }
        self.opened_first = true;
        let cwd = control::focused_cwd(&self.view);
        self.command_on(
            0,
            Command::WorkspaceNew {
                label: None,
                cwd,
                argv: vec![],
            },
            After::Reveal,
        );
    }

    pub(super) fn after_batch(&mut self) {
        self.view.now_ms = now_ms();
        self.keep_contact();
        self.open_first();
        self.check_updates();
        self.ask_status();
        self.check_offers();
        self.check_tools();
        self.show_status();
        self.follow_machine();
        self.paste_expired();
        self.briefing_expired();
        self.expire_message();
        self.expire_toast();
        self.keep_view();
        self.keep_screens(false);
        if let Some((pane, after)) = self.reveal
            && self
                .view
                .model
                .panes
                .get(&pane)
                .is_some_and(|p| match after {
                    After::RevealIn(tab) => p.tab == tab,
                    _ => true,
                })
        {
            control::reveal_new(&mut self.view, pane, after == After::RevealZoomed);
            if let After::RevealFloating(width, height) = after {
                self.view.floating = Some(crate::view::Floating {
                    pane,
                    width,
                    height,
                });
            }
            self.reveal = None;
        }
        self.sync_attachments();
        self.sync_focus();
        self.sync_shown();
        self.notify();
        self.release_held();
        self.mark_seen();
        self.follow_settings();
        let mut effects = control::panel_tick(&mut self.view, self.area);
        effects.extend(control::undo_tick(&mut self.view));
        effects.extend(control::briefing_tick(&mut self.view));
        effects.extend(control::card_tick(&mut self.view));
        self.ask_chats();
        effects.extend(control::jump_tick(&mut self.view, self.area));
        self.run_effects(effects);
    }

    /// Works out what changed since the last batch and delivers the
    /// notices the `[ui.toast]` settings allow.
    pub(super) fn notify(&mut self) {
        let now = Model {
            panes: self.view.model.panes.clone(),
            sessions: self.view.model.sessions.clone(),
            ..Model::default()
        };
        let Some(before) = self.notify_base.replace(now) else {
            return;
        };
        let found = notify::notices(
            &before,
            &self.view.model,
            self.view.focused(),
            self.host_focused,
        );
        if found.is_empty() {
            return;
        }
        let toast = &self.view.config.config.ui.toast;
        let minute = toast.quiet_hours.map(|_| local_minute(&self.view.zone));
        let shown: Vec<Notice> = found
            .into_iter()
            .filter(|n| notify::allowed(n, &self.view.model, toast, minute))
            .collect();
        let until = Instant::now() + Duration::from_secs(toast.delay_seconds).max(NOTICE_GRACE);
        for notice in shown {
            // The newest word on a pane replaces one still waiting.
            self.held.retain(|(_, n)| n.pane != notice.pane);
            self.held.push((until, notice));
        }
    }

    /// Shows the held notices whose delay is over and that are still so.
    pub(super) fn release_held(&mut self) {
        let now = Instant::now();
        if !self.held.iter().any(|(until, _)| *until <= now) {
            return;
        }
        let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|(until, _)| *until <= now);
        self.held = kept;
        let (visible, focused) = (self.view.focused(), self.host_focused);
        let shown: Vec<Notice> = due
            .into_iter()
            .map(|(_, n)| n)
            .filter(|n| notify::still_so(n, &self.view.model, visible, focused))
            .collect();
        self.show_notices(&shown);
    }

    /// Delivers `shown` from this client if it is the active one.
    pub(super) fn show_notices(&mut self, shown: &[Notice]) {
        let Some(last) = shown.last() else {
            return;
        };
        self.view.last_notice = Some(last.pane);
        if self.take_active() {
            let lines: Vec<(&str, &str, Option<PaneId>)> = shown
                .iter()
                .map(|n| (n.title.as_str(), n.body.as_str(), Some(n.pane)))
                .collect();
            let sound = notify::sound(shown, &self.view.model, &self.view.config.config.ui.sound);
            self.deliver(&lines, sound);
        }
    }

    /// Shows a script's notification (`termada notify`) as an agent's is
    /// shown, unless the `[ui.toast]` settings hold notifications back now.
    pub(super) fn announce(&mut self, title: &str, body: &str) {
        let toast = &self.view.config.config.ui.toast;
        let quiet = toast
            .quiet_hours
            .is_some_and(|q| q.holds(local_minute(&self.view.zone)));
        if !quiet && self.take_active() {
            let sound = notify::script_sound(&self.view.config.config.ui.sound);
            self.deliver(&[(title, body, None)], sound);
        }
    }

    /// Whether this is the active client, the one that notifies and acts on
    /// scripts: the one the active-client file names, or any client when
    /// the client it names is gone.
    pub(super) fn take_active(&mut self) -> bool {
        let file = std::fs::read_to_string(&self.endpoint.active_client)
            .ok()
            .and_then(|t| t.trim().parse().ok());
        let own = std::process::id();
        if !notify::should_notify(own, file, alive) {
            return false;
        }
        if file != Some(own) {
            // Taking over from a client that is gone: name this one, so
            // other live clients stand down too.
            self.claim_active();
        }
        true
    }

    /// Shows each `(title, body, pane)` the way `[ui.toast] delivery`
    /// says, with `sound`.
    pub(super) fn deliver(&mut self, shown: &[(&str, &str, Option<PaneId>)], sound: Option<Sound>) {
        let delivery = self.view.config.config.ui.toast.delivery;
        let mut out = io::stdout();
        let terminal = |title: &str, body: &str| {
            crate::desktop::sequence(
                crate::desktop::Osc::of(|name| std::env::var(name).ok()),
                title,
                body,
                std::env::var_os("TMUX").is_some(),
            )
        };
        match delivery {
            ToastDelivery::System => {
                for (title, body, pane) in shown {
                    if self.system_notice(title, body, *pane).is_err() {
                        let _ = out.write_all(terminal(title, body).as_bytes());
                    }
                }
            }
            ToastDelivery::Terminal => {
                for (title, body, _) in shown {
                    let _ = out.write_all(terminal(title, body).as_bytes());
                }
            }
            ToastDelivery::Status => {
                let text = shown
                    .iter()
                    .map(|(title, body, _)| match *body {
                        "" => (*title).to_owned(),
                        b => format!("{title} ({b})"),
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                self.view.tell(text.clone());
                let tx = self.tx.clone();
                // Without the timer the notice stays until the next one.
                let _ = std::thread::Builder::new()
                    .name("toast".into())
                    .spawn(move || {
                        std::thread::sleep(TOAST_FOR);
                        let _ = tx.send(AppEvent::ToastExpired(text));
                    });
            }
            ToastDelivery::Off => return,
        }
        let played = match sound {
            None | Some(Sound::Bell) => Ok(sound.is_none()),
            Some(Sound::Chime(chime)) => crate::sound::chime(chime).map(|()| true),
            Some(Sound::File(file)) => crate::sound::play(&file).map(|()| true),
        };
        let bell = match played {
            Ok(played) => !played,
            Err(why) => {
                if !self.sound_failed {
                    self.sound_failed = true;
                    self.view.tell(format!("Sound not played: {why}"));
                }
                true
            }
        };
        if bell {
            let _ = out.write_all(b"\x07");
        }
        let _ = out.flush();
    }

    /// Shows a notice with the system's notifier; clicking it shows
    /// `pane`. Fails when the system has none here.
    fn system_notice(&self, title: &str, body: &str, pane: Option<PaneId>) -> Result<(), String> {
        let focus = pane
            .and_then(|pane| {
                let exe = std::env::current_exe().ok()?;
                let mut words = vec![exe.display().to_string()];
                if let Some(m) = self
                    .machines
                    .iter()
                    .find(|m| m.model.panes.contains_key(&pane))
                    .filter(|m| m.target.is_remote())
                {
                    words.extend(["--machine".to_owned(), m.target.name().to_owned()]);
                }
                words.extend(["pane".into(), "focus".into(), pane.to_string()]);
                Some(words)
            })
            .unwrap_or_default();
        let tx = self.tx.clone();
        crate::desktop::system(title, body, &focus, move || {
            if let Some(pane) = pane {
                let _ = tx.send(AppEvent::NoticeClicked(pane));
            }
        })
    }

    /// Records the machine this client reached, so a plain `termada`
    /// returns to it.
    pub(super) fn remember_target(&mut self) {
        let last = match &self.machines[0].target {
            Target::Local => crate::last::LOCAL.to_owned(),
            other => other.name().to_owned(),
        };
        if let Err(e) = crate::last::remember(&self.endpoint.last_machine, &last) {
            self.view.message = Some(format!(
                "cannot record {}: {e}",
                self.endpoint.last_machine.display()
            ));
        }
    }

    /// Names this client in the active-client file, at most once a second,
    /// so the client the user types in is the one that notifies.
    pub(super) fn claim_active(&mut self) {
        let now = now_ms();
        if now - self.active_written_ms < 1000 {
            return;
        }
        self.active_written_ms = now;
        // A device attached only to other machines never ran a daemon that
        // made its runtime folder.
        let folder = self
            .endpoint
            .active_client
            .parent()
            .map(|dir| termada_support::fs::create_private_dir(dir, true));
        let written = folder.unwrap_or(Ok(())).and_then(|()| {
            std::fs::write(&self.endpoint.active_client, std::process::id().to_string())
        });
        if let Err(e) = written {
            self.view.message = Some(format!(
                "cannot write {}: {e}",
                self.endpoint.active_client.display()
            ));
        }
    }
}
