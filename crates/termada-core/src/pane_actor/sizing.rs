//! Resizing the terminal, and nudging a program to redraw.

use super::*;

fn fits(view: Size, grid: Size) -> bool {
    view.cols >= grid.cols && view.rows >= grid.rows
}

impl Actor {
    /// A phone can be the only viewer for a moment, either as the desktop
    /// leaves or as both reconnect. Cropping the alternate screen loses cells
    /// a later resize cannot recover. User input still resizes immediately.
    pub(super) fn resize_for_views(&mut self) {
        self.width_kept = false;
        let Some(want) = self.desired_size() else {
            self.pending_resize = None;
            return;
        };
        // An agent draws its whole conversation again at a new width, so a
        // chat waits for the narrower window to be used.
        if self.pinned.is_none() && self.wraps_chat() && want.cols < self.size.cols {
            self.pending_resize = None;
            self.width_kept = true;
            return;
        }
        if (want.cols < self.size.cols || want.rows < self.size.rows) && self.in_alt_screen() {
            self.last_resize = Instant::now();
            self.pending_resize = Some(want);
        } else {
            self.resize_now(want);
        }
    }

    pub(super) fn resize_now(&mut self, view: Size) {
        if view.cols == 0 || view.rows == 0 {
            return;
        }
        self.pending_resize = None;
        self.last_resize = Instant::now();
        if view == self.size {
            return;
        }
        // Growing in height at the same width (e.g. dismissing a phone
        // on-screen keyboard) often needs a follow-up SIGWINCH nudge so
        // full-screen TUIs repaint the newly revealed bottom rows.
        let height_grew_same_cols = view.cols == self.size.cols && view.rows > self.size.rows;
        if let Err(e) = self.term.resize(view.cols, view.rows, CELL_PX.0, CELL_PX.1) {
            tracing::warn!(pane = %self.pane, error = %e, "terminal resize failed");
            return;
        }
        let _ = termada_keeper::resize(self.master_fd, self.link.as_ref(), view.cols, view.rows);
        self.redraw_asked = Some(self.last_resize);
        self.size = view;
        self.full = true;
        self.dirty = true;
        if height_grew_same_cols {
            self.nudge();
        }
    }

    /// True while the program displays the alternate screen.
    pub(super) fn in_alt_screen(&self) -> bool {
        self.term
            .active_screen()
            .is_ok_and(|s| s == ghostty_vt::ActiveScreen::Alternate)
    }

    pub(super) fn chat_in_front(&self) -> bool {
        self.detector.as_ref().is_some_and(Detector::chat_in_front)
    }

    /// True while a chat is in front and every window can wrap it.
    fn wraps_chat(&self) -> bool {
        self.chat_in_front() && self.views.values().all(|view| view.reflows_chats)
    }

    /// Focus may arrive before or after the attachment. A returning window
    /// can reclaim room, but a smaller viewer must interact before shrinking it.
    pub(super) fn reclaim_size(&mut self, from: ConnId) {
        if self.pinned.is_none()
            && self.focus.get(&from) == Some(&true)
            && let Some(view) = self.views.get(&from).map(|view| view.size)
            && let Some(current) = self.desired_size()
            && view != current
            && fits(view, current)
        {
            self.set_active(Some(from));
        }
    }

    /// Losing control restores the widest size without promoting a passive observer.
    pub(super) fn set_active(&mut self, client: Option<ConnId>) {
        self.active = client;
        if self.in_alt_screen()
            && let Some(want) = self.desired_size()
        {
            self.resize_now(want);
        }
    }

    /// The size the PTY should have: pinned size if set; otherwise the active
    /// attached client on the alternate screen (since full-screen programs
    /// other than chats cannot reflow locally), or the widest attached client
    /// (tie-broken by tallest), so narrower clients reflow locally.
    pub(super) fn desired_size(&self) -> Option<Size> {
        self.pinned.or_else(|| {
            let full_screen = self.in_alt_screen() && !self.wraps_chat();
            if full_screen && let Some(view) = self.active.and_then(|id| self.views.get(&id)) {
                return Some(view.size);
            }
            // Before anyone types, prefer a window that can show the whole grid.
            self.views
                .values()
                .map(|view| view.size)
                .max_by_key(|&view| (full_screen && fits(view, self.size), view.cols, view.rows))
        })
    }

    /// Narrows the PTY by one column for a moment; the terminal keeps its size.
    pub(super) fn nudge(&mut self) {
        if self.size.cols > 1 {
            let _ = termada_keeper::resize(
                self.master_fd,
                self.link.as_ref(),
                self.size.cols - 1,
                self.size.rows,
            );
            let now = Instant::now();
            self.redraw_asked = Some(now);
            self.nudge_until = Some(now + REDRAW_NUDGE);
        }
    }

    pub(super) fn end_nudge(&mut self) {
        if let Some(t) = self.nudge_until
            && Instant::now() >= t
        {
            self.nudge_until = None;
            let _ = termada_keeper::resize(
                self.master_fd,
                self.link.as_ref(),
                self.size.cols,
                self.size.rows,
            );
        }
    }

    pub(super) fn apply_pending_resize(&mut self) {
        if let Some(view) = self.pending_resize
            && self.last_resize.elapsed() >= RESIZE_DEBOUNCE
        {
            self.resize_now(view);
        }
    }
}
