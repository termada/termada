//! Keeps the daemon and the host terminal in step with what the window shows.

use super::*;

impl App {
    pub(super) fn pane_rects(&self) -> Vec<(PaneId, Rect)> {
        let r = draw::regions(&self.view, self.area);
        draw::pane_rects(&self.view, r.panes)
    }

    pub(super) fn sync_attachments(&mut self) {
        let shown: HashMap<_, _> = self
            .pane_rects()
            .into_iter()
            .filter(|(_, r)| r.width > 0 && r.height > 0)
            // A pane whose machine is not connected is watched once it is.
            .filter_map(|(p, r)| {
                let at = machines::of_pane(&self.machines, p)?;
                self.machines[at].conn.as_ref()?;
                let size = Size {
                    cols: r.width,
                    rows: r.height,
                };
                Some((p, (at, size)))
            })
            .collect();
        let gone: Vec<PaneId> = self
            .attached
            .keys()
            .filter(|p| !shown.contains_key(p))
            .copied()
            .collect();
        for pane in gone {
            if let Some((at, _)) = self.attached.remove(&pane) {
                self.send_to(at, &ClientMsg::Detach { pane });
            }
        }
        for (pane, (at, view)) in shown {
            match self.attached.get(&pane) {
                None => self.send_to(at, &ClientMsg::Attach { pane, view }),
                Some((_, old)) if *old != view => {
                    self.send_to(at, &ClientMsg::ViewSize { pane, view })
                }
                Some(_) => continue,
            }
            self.attached.insert(pane, (at, view));
        }
    }

    /// Tells panes when the keys move between them: the
    /// pane that gets them hears focus gained, which also gives it this
    /// window's size, and the one that loses them hears focus lost.
    pub(super) fn sync_focus(&mut self) {
        let now = self.view.focused().filter(|_| self.host_focused).map(|p| {
            let program = match self.view.model.panes.get(&p).map(|pane| &pane.status) {
                Some(PaneStatus::Running { child_pid }) => Some(*child_pid),
                _ => None,
            };
            (p, program)
        });
        let repeat = std::mem::take(&mut self.repeat_focus) && !self.quit;
        if (now == self.focus_sent && !repeat)
            || now.is_some_and(|(p, _)| !self.attached.contains_key(&p))
        {
            return;
        }
        if let Some((old, _)) = self.focus_sent
            && now.is_none_or(|(p, _)| p != old)
        {
            self.input(old, InputEvent::Focus(false));
        }
        if let Some((new, _)) = now {
            self.input(new, InputEvent::Focus(true));
        }
        self.focus_sent = now;
    }

    /// Tells the machine whose workspace is shown what this window shows,
    /// when that changes, so its scripts and plugins know the focused pane.
    pub(super) fn sync_shown(&mut self) {
        let Some(workspace) = self.view.workspace else {
            return;
        };
        let Some(at) = machines::of_workspace(&self.machines, workspace) else {
            return;
        };
        let panes = draw::regions(&self.view, self.area).panes;
        let shown = termada_proto::Shown {
            workspace: Some(workspace),
            tab: self.view.tab().map(|t| t.id),
            pane: self.view.focused(),
            area: Some(Size {
                cols: panes.width,
                rows: panes.height,
            }),
            zoomed: self.view.zoomed,
            floating: self.view.floating.map(|f| f.pane),
        };
        let speaks = self.machines[at]
            .conn
            .as_ref()
            .is_some_and(|c| c.server.minor >= termada_proto::SHOWN_MINOR);
        if !speaks || self.shown_sent == Some((at, shown)) {
            return;
        }
        self.send_to(at, &ClientMsg::Shown(shown));
        self.shown_sent = Some((at, shown));
    }

    pub(super) fn mark_seen(&mut self) {
        let finished: HashSet<SessionId> = self
            .view
            .model
            .sessions
            .values()
            .filter(|s| s.finished_unseen)
            .map(|s| s.id)
            .collect();
        self.seen_sent.retain(|s| finished.contains(s));
        if let Some(session) = self.view.focused_session().map(|s| s.id)
            && finished.contains(&session)
            && self.seen_sent.insert(session)
        {
            self.command(Command::SessionSeen { session }, After::Nothing);
        }
    }

    /// Writes the host window title (OSC 2) when the template's result
    /// changes. Control characters are dropped: part of the title comes
    /// from programs in panes. Reports the view's folder to the host
    /// terminal as its working directory, again after each resize and
    /// focus change so it stays the last one the terminal saw.
    pub(super) fn report_view_folder(&self) {
        let Some(shown) = &self.shown else {
            return;
        };
        let report = crate::views::folder_report(shown.dir());
        let mut out = io::stdout();
        let _ = out.write_all(report.as_bytes()).and_then(|()| out.flush());
    }

    /// Tells machine `only`, or every machine, the terminal's colours, so
    /// programs in its panes that ask get them.
    pub(super) fn report_host_colors(&mut self, only: Option<usize>) {
        let host = self.view.host_colors;
        if host.text.is_none() && host.background.is_none() {
            return;
        }
        let rgb = |(r, g, b): (u8, u8, u8)| [r, g, b];
        let msg = ClientMsg::HostColors {
            text: host.text.map(rgb),
            background: host.background.map(rgb),
        };
        let ready: Vec<usize> = (0..self.machines.len())
            .filter(|i| only.is_none_or(|o| o == *i))
            .filter(|i| self.machines[*i].conn.is_some())
            .collect();
        for index in ready {
            self.send_to(index, &msg);
        }
    }

    /// Asks the terminal for its colours when [`host_colors::ASK_EVERY`]
    /// has passed, or at once after the window comes back into focus.
    /// Over SSH/mosh/tmux, only asks once per start/focus rather than polling.
    pub(super) fn ask_colors(&mut self) -> io::Result<()> {
        if !self.view.term_caps.osc_colors {
            return Ok(());
        }
        if let Some(at) = self.colors_asked
            && (!self.view.term_caps.poll_osc_colors || at.elapsed() < host_colors::ASK_EVERY)
        {
            return Ok(());
        }
        self.colors_asked = Some(Instant::now());
        host_colors::ask(now_ms())
    }

    pub(super) fn update_title(&mut self) -> io::Result<()> {
        let title = self.view.window_title().map(|t| osc_text(&t));
        if title.is_some() && title != self.title {
            let mut out = io::stdout();
            write!(out, "\x1b]2;{}\x07", title.as_deref().unwrap_or_default())?;
            out.flush()?;
        }
        self.title = title;
        Ok(())
    }

    pub(super) fn update_cursor_shape(&mut self) -> io::Result<()> {
        let shape = self
            .view
            .focused()
            .and_then(|p| self.view.screens.get(&p))
            .and_then(|s| s.cursor)
            .map(|c| c.shape);
        if shape != self.cursor_shape {
            self.cursor_shape = shape;
            let style = match shape {
                Some(CursorShape::Bar) => SetCursorStyle::SteadyBar,
                Some(CursorShape::Underline) => SetCursorStyle::SteadyUnderScore,
                _ => SetCursorStyle::SteadyBlock,
            };
            execute!(io::stdout(), style)?;
        }
        Ok(())
    }
}
