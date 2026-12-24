//! What comes from the program: reading its terminal and what it shows.

use super::*;
use termada_proto::{AgentState, ReportBody};

impl Actor {
    pub(super) fn scroll_offset(&self) -> u32 {
        self.term.scrollbar().map_or(0, |b| {
            u32::try_from(b.total.saturating_sub(b.offset + b.len)).unwrap_or(u32::MAX)
        })
    }

    /// The link under cell `x` of view row `y`: the OSC 8 link there with
    /// the cells around it that share it, else a URL in the row's text.
    pub(super) fn link_at(&self, x: u16, y: u16) -> Option<termada_proto::PaneLink> {
        let uri = |col: u16| {
            self.term
                .viewport_hyperlink_uri(col, u32::from(y))
                .ok()
                .flatten()
                .filter(|u| !u.is_empty())
        };
        let link = |url, start_col, end_col| termada_proto::PaneLink {
            url,
            row: y,
            start_col,
            end_col,
            scroll_offset: self.screen.scroll_offset,
        };
        if let Some(url) = uri(x) {
            let same = |col: &u16| uri(*col).as_ref() == Some(&url);
            let start = (0..x).rev().take_while(same).last().unwrap_or(x);
            let end = (x + 1..self.screen.size.cols)
                .take_while(same)
                .last()
                .unwrap_or(x);
            return Some(link(url, start, end));
        }
        let (text, starts) = termada_proto::screen_row_text(self.screen.rows.get(usize::from(y))?);
        let col = starts.iter().rposition(|s| *s <= x)?;
        let (url, first, last) = termada_proto::links::url_at(&text, col)?;
        Some(link(url, *starts.get(first)?, *starts.get(last)?))
    }

    /// Takes the user's terminal colours: queries are answered with them,
    /// a `CSI ? 996 n` with light or dark by the background, and a program
    /// that turned on mode 2031 hears `CSI ? 997 ; 1|2 n` when that flips.
    pub(super) fn host_colors(&mut self, text: Option<[u8; 3]>, background: Option<[u8; 3]>) {
        let rgb = |[r, g, b]: [u8; 3]| RgbColor { r, g, b };
        if let Err(e) = self
            .term
            .set_default_colors(text.map(rgb), background.map(rgb))
        {
            tracing::warn!(pane = %self.pane, error = %e, "terminal colours not set");
        }
        let scheme = background.map(|[r, g, b]| {
            let light = u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 >= 128_000;
            if light {
                ColorScheme::Light
            } else {
                ColorScheme::Dark
            }
        });
        let before = self.term.set_color_scheme(scheme);
        if let Some(now) = scheme
            && before != scheme
            && self
                .term
                .mode_get(MODE_COLOR_SCHEME_REPORT)
                .unwrap_or(false)
        {
            let report: &[u8] = match now {
                ColorScheme::Dark => b"\x1b[?997;1n",
                ColorScheme::Light => b"\x1b[?997;2n",
            };
            self.write(report);
        }
    }

    pub(super) fn read_master(&mut self) {
        // Taken out while `feed` needs the rest of the actor.
        let mut buf = std::mem::take(&mut self.read_buf);
        let mut total = 0;
        while total < READ_BUDGET {
            let Some(master) = self.master.as_mut() else {
                break;
            };
            match master.read(&mut buf) {
                Ok(0) => {
                    self.master = None;
                    break;
                }
                Ok(n) => {
                    total += n;
                    self.feed(&buf[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // EIO: every slave side closed (the program ended).
                Err(_) => {
                    self.master = None;
                    break;
                }
            }
        }
        self.read_buf = buf;
    }

    /// Notes a program that clears what it showed after a resize and draws it
    /// again. Output at the scrollback limit also drops rows, but never half
    /// of them at once.
    fn watch_redraw(&mut self, history_before: usize) {
        let asked = self
            .redraw_asked
            .is_some_and(|at| at.elapsed() < REDRAW_WITHIN);
        if self.redraw.is_none() && !asked {
            return;
        }
        let now = Instant::now();
        let blank = screen_text(&self.term, 0).trim().is_empty();
        let since = match self.redraw {
            Some(redraw) => redraw.since,
            None if blank && !self.shows_nothing() => now,
            None if self.term.scrollback_rows().unwrap_or(0) < history_before / 2 => now,
            None => return,
        };
        self.redraw = Some(Redraw {
            since,
            last_output: now,
            blank,
        });
    }

    /// Whether the screen last sent to the windows is empty.
    fn shows_nothing(&self) -> bool {
        self.screen
            .rows
            .iter()
            .all(|row| termada_proto::screen_row_text(row).0.trim().is_empty())
    }

    /// Feeds program output to the terminal and collects what it produced.
    pub(super) fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let titled = self.osc.observe(bytes);
        self.take_resume_reports();
        if titled {
            self.dirty = true;
        }
        let listened = self.listens_for_focus();
        let alt_before = self.in_alt_screen();
        let history_before = self.term.scrollback_rows().unwrap_or(0);
        self.term.write(bytes);
        self.watch_redraw(history_before);
        if self.in_alt_screen() != alt_before
            && let Some(want) = self.desired_size()
        {
            self.resize_now(want);
        }
        if self.has_focus() && !listened && self.listens_for_focus() {
            self.write_focus(true);
        }
        self.keep_modes();
        self.dirty = true;
        self.unsaved = true;
        if self.heard_at.is_none_or(|at| at.elapsed() >= HEARD_EVERY) {
            self.heard_at = Some(Instant::now());
            let _ = self.facts.send(Fact::Heard { pane: self.pane });
        }
        if let Some(d) = self.detector.as_mut() {
            d.screen_changed();
        }
        self.shells_due = true;
        if self.osc.take_status_query() {
            self.write(osc::STATUS_ANSWER);
        }
        let replies = self
            .replies
            .lock()
            .map(|mut r| std::mem::take(&mut *r))
            .unwrap_or_default();
        if !replies.is_empty() {
            self.write(&replies);
        }
        for _ in 0..self.term.take_bell_count() {
            let _ = self.signals.send(PaneSignal::Bell);
        }
        for clip in self.term.take_clipboard_writes() {
            let _ = self.signals.send(PaneSignal::Clipboard(
                String::from_utf8_lossy(&clip).into_owned(),
            ));
        }
        if let Some(cwd) = self
            .term
            .take_pwd_changes()
            .last()
            .and_then(|p| osc::parse_reported_cwd(p))
            && self.cwd.as_ref() != Some(&cwd)
        {
            self.cwd = Some(cwd.clone());
            let _ = self.facts.send(Fact::Events(vec![Event::PaneCwdChanged {
                pane: self.pane,
                cwd,
            }]));
        }
    }

    /// Runs agent detection when a look is due.
    pub(super) fn detect(&mut self) {
        let (Some(detector), Some(_)) = (self.detector.as_mut(), self.master.as_ref()) else {
            return;
        };
        let now = Instant::now();
        let status = (now >= detector.due())
            .then(|| self.osc.take_status())
            .flatten();
        let (term, osc) = (&self.term, &self.osc);
        let read = || ScreenText {
            screen: screen_text(term, 0),
            osc_title: osc.title().unwrap_or_default().to_owned(),
            osc_progress: osc.progress().unwrap_or_default().to_owned(),
            program_blocked: status.as_ref().map(|s| {
                matches!(
                    s,
                    osc::ProgramStatus::Reported {
                        state: AgentState::Blocked,
                        ..
                    }
                )
            }),
        };
        let was_chat = detector.chat_in_front();
        let seen = detector.tick(now, self.master_fd, read);
        let chat_changed = was_chat != detector.chat_in_front();
        if let Some(obs) = seen {
            // The agent's folder is the pane's now, so the shell reporting
            // its own again later is news.
            if obs.cwd.is_some() {
                self.cwd.clone_from(&obs.cwd);
            }
            self.agent_pid
                .store(obs.agent_pid.unwrap_or(0), Ordering::Relaxed);
            let _ = self.facts.send(Fact::Observed(obs));
        }
        if chat_changed && self.in_alt_screen() {
            self.dirty = true;
            self.resize_for_views();
        }
        // After the look, so a program that just took the terminal is not
        // cleared by the look that notices it. Once a look, so a program
        // flipping its status cannot flood the event log.
        if let Some(status) = status {
            self.report_status(status);
        }
    }

    /// Passes on the program's newest OSC 7501 status as a report.
    fn report_status(&mut self, status: osc::ProgramStatus) {
        let Some(detector) = self.detector.as_mut() else {
            return;
        };
        let body = match status {
            osc::ProgramStatus::Cleared => {
                detector.forget_state();
                ReportBody::Released { agent: None }
            }
            osc::ProgramStatus::Reported {
                state,
                app,
                message,
            } => {
                let known = detector.agent().map(|a| a.as_str().to_owned());
                let front = detector.front_name().map(str::to_owned);
                let Some(agent) = known.or(app).or(front) else {
                    return;
                };
                ReportBody::Agent {
                    agent,
                    state,
                    message,
                    agent_session_id: None,
                    agent_session_path: None,
                    resume_argv: None,
                    permission_mode: None,
                }
            }
        };
        self.status_seq += 1;
        let (ack, _) = tokio::sync::oneshot::channel();
        let _ = self.facts.send(Fact::Reported {
            report: Box::new(termada_proto::PaneReport {
                pane: self.pane,
                source: termada_proto::STATUS_SOURCE.to_owned(),
                seq: self.status_seq,
                body,
                unplaced: None,
            }),
            ack,
        });
    }

    /// Reads the agent's footer, at most every [`SHELLS_EVERY`] while the
    /// screen changes: tells the core when the shells it counts change, and
    /// once when it says the agent saves no transcript.
    pub(super) fn read_footer(&mut self) {
        if !self.shells_due || self.shells_at.elapsed() < SHELLS_EVERY || self.exit.is_some() {
            return;
        }
        self.shells_due = false;
        self.shells_at = Instant::now();
        let screen = screen_text(&self.term, 0);
        if !self.not_saving_told && termada_agents::not_saving(&screen) == Some(true) {
            self.not_saving_told = true;
            let _ = self.facts.send(Fact::NotSaving { pane: self.pane });
        }
        // With the footer out of view the count stays as it was.
        let Some(shells) = termada_agents::background_shells(&screen) else {
            return;
        };
        if self.shells != Some(shells) {
            self.shells = Some(shells);
            let _ = self.facts.send(Fact::Shells {
                pane: self.pane,
                shells,
            });
        }
    }

    pub(super) fn read_link(&mut self) {
        let Some(link) = self.link.as_mut() else {
            return;
        };
        match link.read_exit() {
            Ok(Some(code)) => self.on_exit(Some(code), ExitReason::ProcessEnded),
            Ok(None) => {}
            Err(_) => {
                self.link = None;
                if self.exit.is_none() && !self.closing {
                    self.on_exit(None, ExitReason::KeeperGone);
                }
            }
        }
    }
}
