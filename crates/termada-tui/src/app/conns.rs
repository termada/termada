//! Connections to the daemons of each machine, and what is sent over them.

use super::*;

impl App {
    /// A disappearing terminal cannot rely on the Link thread running
    /// after process exit. Give all reachable machines one shared deadline.
    pub(super) fn finish_links(&mut self, rx: &Receiver<AppEvent>) {
        let mut waiting: HashSet<_> = self
            .machines
            .iter()
            .filter_map(|m| m.conn.as_ref())
            .filter(|conn| conn.finish_link())
            .map(|conn| conn.id)
            .collect();
        let deadline = Instant::now() + Duration::from_millis(300);
        while !waiting.is_empty()
            && let Some(left) = deadline.checked_duration_since(Instant::now())
            && let Ok(event) = rx.recv_timeout(left)
        {
            match event {
                AppEvent::Disconnected(id) => {
                    waiting.remove(&id);
                }
                AppEvent::TerminalClosed => self.terminal_closed = true,
                _ => {}
            }
        }
    }

    /// Sends `msg` to the machine that owns what it names.
    pub(super) fn send(&mut self, msg: &ClientMsg) {
        if let Some(at) = self.route(msg) {
            self.send_to(at, msg);
        }
    }

    /// The machine `msg` is for: a pane's own machine, else the machine
    /// owning the records it names, else the focused workspace's. `None`
    /// when it names records on two machines, or a pane no machine has.
    pub(super) fn route(&mut self, msg: &ClientMsg) -> Option<usize> {
        let owner = match msg {
            ClientMsg::Attach { pane, .. }
            | ClientMsg::Detach { pane }
            | ClientMsg::ViewSize { pane, .. }
            | ClientMsg::Input { pane, .. }
            | ClientMsg::Scroll { pane, .. } => return machines::of_pane(&self.machines, *pane),
            ClientMsg::Command { command, .. } => machines::owner(&self.machines, command),
            ClientMsg::Query { query, .. } => machines::owner(&self.machines, query),
            ClientMsg::Run { job, .. } => machines::owner(&self.machines, job),
            _ => Ok(None),
        };
        match owner {
            Ok(found) => Some(found.unwrap_or_else(|| self.focused_machine())),
            Err(machines::Mixed) => {
                self.view.message =
                    Some("panes, tabs, and sessions cannot move between machines".into());
                None
            }
        }
    }

    pub(super) fn send_to(&mut self, at: usize, msg: &ClientMsg) {
        let Some(machine) = self.machines.get_mut(at) else {
            return;
        };
        let asked = matches!(
            msg,
            ClientMsg::Input { .. } | ClientMsg::Command { .. } | ClientMsg::Run { .. }
        );
        let Some(conn) = &mut machine.conn else {
            if asked && machine.target.is_remote() {
                self.view.message = Some(format!("{} is not connected", machine.name()));
            }
            return;
        };
        if conn.server.view_only {
            match msg {
                ClientMsg::Input { .. } | ClientMsg::Scroll { .. } => {
                    self.view.message =
                        Some(format!("{} lets this device look only", machine.name()));
                    return;
                }
                // The machine sizes its panes for the people who type.
                ClientMsg::ViewSize { .. } => return,
                _ => {}
            }
        }
        if let Err(e) = conn.send(msg) {
            let status = format!("cannot send to {}: {e}; reconnecting…", machine.name());
            self.lost(at, Trouble::Waiting(status));
        }
    }

    /// The machine the focused workspace is on, else the first.
    pub(super) fn focused_machine(&self) -> usize {
        self.view
            .workspace
            .and_then(|w| machines::of_workspace(&self.machines, w))
            .unwrap_or(0)
    }

    /// Starts reaching machine `index` in the background.
    pub(super) fn reach(&mut self, index: usize) {
        if index >= self.machines.len() {
            return;
        }
        // Connecting is not trouble: the status line says so in plain
        // words, and an error shows only if the machine cannot be reached.
        // A new wake ends the tries of any earlier one.
        let (wake, woken) = mpsc::channel();
        self.machines[index].wake = Some(wake);
        if let Err(e) = conn::spawn_reconnect(
            self.endpoint.clone(),
            self.machines[index].target.clone(),
            index,
            self.tx.clone(),
            woken,
        ) {
            let machine = &mut self.machines[index];
            machine.status = Some(Trouble::Error(format!(
                "cannot reach {}: {e}",
                machine.name()
            )));
        }
    }

    /// Tries machine `index`, which the window is trying to reach, now
    /// rather than at its next try; `asked` when the user asked, so a try
    /// that fails says why. Unasked, once in [`WAKE_EVERY`] at most.
    pub(super) fn try_now(&mut self, index: usize, asked: bool) {
        let Some(machine) = self.machines.get_mut(index) else {
            return;
        };
        if machine.conn.is_some() || machine.ended.is_some() || !machine.target.is_remote() {
            return;
        }
        if !asked && machine.woken.is_some_and(|t| t.elapsed() < WAKE_EVERY) {
            return;
        }
        if machine.wake.as_ref().is_some_and(|w| w.send(()).is_ok()) {
            machine.woken = (!asked).then(Instant::now);
            machine.asked |= asked;
            // Its heading says it is reconnecting until the try ends.
            machine.offline = None;
        }
    }

    /// Asks each other machine whether it is there every two seconds, and
    /// reaches one again that has not answered for `GONE_AFTER`.
    pub(super) fn keep_contact(&mut self) {
        for index in 0..self.machines.len() {
            let machine = &mut self.machines[index];
            let pings = machine.target.is_remote() && machine.conn.is_some();
            if pings && machine.heard.quiet() > GONE_AFTER {
                let status = format!(
                    "no answer from {} for {} s, reconnecting…",
                    machine.name(),
                    GONE_AFTER.as_secs()
                );
                self.lost(index, Trouble::Waiting(status));
            } else if pings && machine.last_ping.elapsed() >= PING_EVERY {
                machine.last_ping = Instant::now();
                self.send_to(index, &ClientMsg::Ping);
            }
        }
    }

    /// Machine `index` has no connection now: what needed it is dropped,
    /// the bar says `status`, and it is reached again.
    pub(super) fn lost(&mut self, index: usize, status: Trouble) {
        self.drop_conn(index);
        if let Some(reason) = self.machines[index].ended.clone() {
            self.handle(AppEvent::Ended(index, reason));
            return;
        }
        self.machines[index].status = Some(status);
        self.reach(index);
    }

    /// Ends machine `index`'s connection and what waited on it: attached
    /// panes, a paste, the briefing, a search, and any job's answer.
    pub(super) fn drop_conn(&mut self, index: usize) {
        let machine = &mut self.machines[index];
        // Dropping the connection ends its ssh, if it is still running.
        machine.conn = None;
        // The old connection's reader is ignored from here on.
        machine.current.store(0, Ordering::Relaxed);
        self.forget_attachments(index);
        self.paste_lost(index);
        self.briefing_lost(index);
        self.search_lost(index);
        self.build_lost(index);
        self.jobs.retain(|_, (at, _)| *at != index);
    }

    /// The machine whose current connection is `id`.
    pub(super) fn machine_of_conn(&self, id: u64) -> Option<usize> {
        self.machines
            .iter()
            .position(|m| m.current.load(Ordering::Relaxed) == id)
    }

    /// The machine name, home, and shell the client uses follow the
    /// focused workspace's machine.
    pub(super) fn follow_machine(&mut self) {
        let machine = &self.machines[self.focused_machine()];
        let remote = machine.target.is_remote();
        let info = machine.info.as_ref();
        if let Some(info) = info {
            self.view.host.clone_from(&info.name);
        }
        self.view.remote_home = info.and_then(|i| i.home.clone()).filter(|_| remote);
        self.view.shell = info
            .and_then(|i| i.shell.clone())
            .filter(|_| remote)
            .unwrap_or_else(|| self.local_shell.clone());
    }
}
