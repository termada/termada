//! Resizing the terminal, and nudging a program to redraw.

use super::*;

impl Actor {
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

    /// Widest attached client that currently gives this pane focus.
    pub(super) fn widest_focused(&self) -> Option<ConnId> {
        self.focused
            .iter()
            .filter_map(|id| self.views.get(id).map(|sz| (*id, *sz)))
            .max_by_key(|(_, sz)| (sz.cols, sz.rows))
            .map(|(id, _)| id)
    }

    /// Marks `from` as the active client and resizes immediately if the pane
    /// is on the alternate screen.
    pub(super) fn set_active(&mut self, from: ConnId) {
        self.active = Some(from);
        if self.in_alt_screen()
            && let Some(want) = self.desired_size()
        {
            self.resize_now(want);
        }
    }

    /// The size the PTY should have: pinned size if set; otherwise the active
    /// attached client on the alternate screen (since full-screen TUIs cannot
    /// reflow locally), or the widest attached client (tie-broken by tallest)
    /// on the normal screen so narrower clients reflow locally.
    pub(super) fn desired_size(&self) -> Option<Size> {
        self.pinned.or_else(|| {
            if self.in_alt_screen()
                && let Some(view) = self.active.and_then(|id| self.views.get(&id).copied())
            {
                return Some(view);
            }
            self.views
                .values()
                .copied()
                .max_by_key(|sz| (sz.cols, sz.rows))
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
            self.nudge_until = Some(Instant::now() + REDRAW_NUDGE);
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
