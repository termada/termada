//! The last screens kept for each pane, shown until it draws again.

use super::*;

impl App {
    /// Draws each machine not connected yet as the view last showed it, and
    /// each shown pane as it last looked until its first frame replaces it,
    /// so a window that starts again does not open blank.
    pub(super) fn load_last_screens(&mut self) {
        let Some(shown) = &self.shown else {
            return;
        };
        let last = match shown.last_screens() {
            Ok(last) => last,
            Err(e) => {
                self.view.message = Some(format!("cannot read this window's last screens: {e}"));
                return;
            }
        };
        for (name, model) in last.machines {
            if let Some(m) = self
                .machines
                .iter_mut()
                .find(|m| m.conn.is_none() && m.seq == 0 && m.target.name() == name)
            {
                m.model = model;
            }
        }
        for screen in last.screens {
            self.view
                .screens
                .entry(screen.pane)
                .or_insert_with(|| screen.into_view());
        }
        self.remodel(None);
    }

    /// Writes the last screens every 5 s while a machine is connected, and
    /// at once when `now`.
    pub(super) fn keep_screens(&mut self, now: bool) {
        let connected = self.machines.iter().any(|m| m.conn.is_some());
        let due = self.shown.as_ref().is_some_and(|s| s.screens_due());
        if !(now || connected && due) {
            return;
        }
        let last = self.last_screens();
        if let Some(shown) = &mut self.shown
            && let Err(e) = shown.keep_screens(last)
        {
            self.view.message = Some(format!("cannot save this window's last screens: {e}"));
        }
    }

    /// Each machine's model and the shown panes' screens, the focused
    /// pane's first. The models keep only the turns the review panels
    /// show or would open on.
    pub(super) fn last_screens(&mut self) -> LastScreens {
        let focused = self.view.focused();
        let mut panes: Vec<PaneId> = self.pane_rects().into_iter().map(|(p, _)| p).collect();
        panes.sort_by_key(|p| Some(*p) != focused);
        let shown: HashSet<TurnId> = self
            .view
            .panels
            .values()
            .flat_map(|p| {
                let scoped = match p.scope {
                    DiffScope::Turn(turn) => Some(turn),
                    _ => None,
                };
                scoped.into_iter().chain(control::latest_turn(
                    &self.view,
                    p.pane,
                    p.place.as_deref(),
                ))
            })
            .collect();
        let machines = self
            .machines
            .iter_mut()
            .filter(|m| !m.model.workspaces.is_empty())
            .map(|m| {
                let model = last_screens::with_turns(&mut m.model, &shown);
                (m.target.name().to_owned(), model)
            })
            .collect();
        LastScreens {
            machines,
            screens: panes
                .into_iter()
                .filter_map(|p| self.view.screens.get(&p).map(|s| Screen::of(p, s)))
                .collect(),
        }
    }
}
