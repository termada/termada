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

    /// Largest attached client other than `exclude` (by cell area).
    pub(super) fn largest_attached(&self, exclude: Option<ConnId>) -> Option<(ConnId, Size)> {
        self.views
            .iter()
            .filter(|(id, _)| Some(**id) != exclude)
            .max_by_key(|(id, sz)| (u32::from(sz.cols) * u32::from(sz.rows), **id))
            .map(|(id, sz)| (*id, *sz))
    }

    /// Largest attached client strictly larger than `current` (in either
    /// dimension and total area).
    pub(super) fn larger_attached(&self, exclude: ConnId, current: Size) -> Option<(ConnId, Size)> {
        let cur_area = u32::from(current.cols) * u32::from(current.rows);
        self.largest_attached(Some(exclude))
            .filter(|(_, sz)| u32::from(sz.cols) * u32::from(sz.rows) > cur_area)
    }

    /// When a smaller owner should yield back to a larger attached client.
    pub(super) fn small_owner_reclaim_at(&self) -> Option<Instant> {
        if self.pinned.is_some() {
            return None;
        }
        let owner = self.owner?;
        let view = self.owner_view?;
        let input_at = self.owner_input_at?;
        self.larger_attached(owner, view)?;
        Some(input_at + SMALL_OWNER_IDLE)
    }

    /// Restores a larger attached client's size once a smaller owner has been
    /// idle for [`SMALL_OWNER_IDLE`].
    pub(super) fn maybe_reclaim_smaller_owner(&mut self) {
        let Some(due) = self.small_owner_reclaim_at() else {
            return;
        };
        if Instant::now() < due {
            return;
        }
        let (Some(owner), Some(view)) = (self.owner, self.owner_view) else {
            return;
        };
        if let Some((next, next_view)) = self.larger_attached(owner, view) {
            self.owner = Some(next);
            self.owner_view = Some(next_view);
            self.owner_input_at = None;
            self.resize_now(self.pinned.unwrap_or(next_view));
        }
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
