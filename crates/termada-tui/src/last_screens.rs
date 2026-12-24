//! A view's last screens: each machine's model and the shown panes'
//! screens, kept in the view's folder so a window that starts before a
//! machine answers draws that machine's panes as they were.

use std::collections::HashSet;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use termada_proto::{Model, PaneId, Row, Size, TurnId};

use crate::view::PaneView;

/// The most the file may hold; screens are left out until it fits.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const FILE: &str = "screens.cbor";

/// What the file holds.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LastScreens {
    /// Each machine's model, by the name the client reaches it by.
    pub machines: Vec<(String, Model)>,
    /// The shown panes' screens, the focused pane's first.
    pub screens: Vec<Screen>,
}

/// One pane's screen.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    pub pane: PaneId,
    /// Its terminal size.
    pub size: Size,
    /// Its rows.
    pub rows: Vec<Row>,
    /// The program's window title.
    pub title: Option<String>,
}

impl Screen {
    /// The screen `view` shows for `pane`.
    pub fn of(pane: PaneId, view: &PaneView) -> Self {
        Self {
            pane,
            size: view.size,
            rows: view.rows.clone(),
            title: view.title.clone(),
        }
    }

    /// The screen as a pane view, with no cursor.
    pub fn into_view(self) -> PaneView {
        PaneView {
            size: self.size,
            rows: self.rows,
            title: self.title,
            ..PaneView::default()
        }
    }
}

impl LastScreens {
    /// The file's bytes: screens are left out from the last until it fits
    /// in [`MAX_BYTES`]. Fails when the models alone do not fit.
    pub fn encode(mut self) -> io::Result<Vec<u8>> {
        let screens = std::mem::take(&mut self.screens);
        // The screens array's length grows by at most 8 bytes.
        let Some(mut room) = MAX_BYTES.checked_sub(cbor(&self)?.len() + 8) else {
            return Err(io::Error::other(format!(
                "the machines' models alone are over {} MB",
                MAX_BYTES >> 20
            )));
        };
        for screen in screens {
            let Some(left) = room.checked_sub(cbor(&screen)?.len()) else {
                break;
            };
            room = left;
            self.screens.push(screen);
        }
        cbor(&self)
    }
}

fn cbor<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    termada_proto::to_cbor(value).map_err(io::Error::other)
}

/// A copy of `model` holding only the `turns` named, which is all a window
/// draws before the machine answers; each session's hundred turns would
/// outgrow the file. `model` is left as it was.
pub fn with_turns(model: &mut Model, turns: &HashSet<TurnId>) -> Model {
    let all = std::mem::take(&mut model.turns);
    let mut copy = model.clone();
    copy.turns = all
        .iter()
        .filter(|(id, _)| turns.contains(id))
        .map(|(id, turn)| (*id, turn.clone()))
        .collect();
    model.turns = all;
    copy
}

/// Writes `last` in `dir` unless it is what `written` says the file
/// holds, and gives the fingerprint of what it holds now.
pub fn keep(dir: &Path, last: LastScreens, written: Option<u64>) -> io::Result<u64> {
    let bytes = last.encode()?;
    let print = fingerprint(&bytes);
    if written != Some(print) {
        termada_support::fs::write_private(&dir.join(FILE), &bytes)?;
    }
    Ok(print)
}

/// A fingerprint of `bytes`, to skip writing what is already there.
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// The last screens in `dir`; none written yet is empty.
pub fn load(dir: &Path) -> io::Result<LastScreens> {
    match fs::read(dir.join(FILE)) {
        Ok(bytes) => termada_proto::from_cbor(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(LastScreens::default()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use termada_proto::{Cell, Style};

    fn screen(cols: usize) -> Screen {
        let cell = Cell {
            text: "x".into(),
            width: 1,
            style: Style::default(),
        };
        Screen {
            pane: PaneId::new(),
            size: Size::default(),
            rows: vec![vec![cell; cols]; 100],
            title: None,
        }
    }

    #[test]
    fn screens_are_left_out_from_the_last_until_the_file_fits() {
        let kept = screen(10);
        let pane = kept.pane;
        let last = LastScreens {
            machines: vec![("far".into(), Model::default())],
            screens: vec![kept, screen(4_000), screen(4_000)],
        };
        let bytes = last.encode().unwrap();
        assert!(bytes.len() <= MAX_BYTES);
        let back: LastScreens = termada_proto::from_cbor(&bytes).unwrap();
        assert_eq!(back.machines.len(), 1);
        let panes: Vec<PaneId> = back.screens.iter().map(|s| s.pane).collect();
        assert_eq!(panes[0], pane);
        assert!(panes.len() < 3);
    }

    /// Regression: a model holding over 2 MB of turns could not be saved,
    /// so the window stopped keeping its last screens without a word.
    #[test]
    fn a_model_with_many_turns_still_saves() {
        let mut model = Model::default();
        let session = termada_proto::SessionId::new();
        let ids: Vec<TurnId> = (0..300)
            .map(|number| {
                let id = TurnId::new();
                let turn = termada_proto::Turn {
                    id,
                    session,
                    number,
                    agent_turn_id: None,
                    prompt: Some("x".repeat(10_000)),
                    started_ms: 0,
                    ended_ms: None,
                    outcome: None,
                    summary: None,
                    places: Vec::new(),
                    authored: Vec::new(),
                    checks: Vec::new(),
                    changes_unavailable: false,
                    restored: None,
                    source: termada_proto::TurnSource::Report,
                };
                model.turns.insert(id, turn);
                id
            })
            .collect();
        let shown = HashSet::from([ids[7]]);
        let last = LastScreens {
            machines: vec![("here".into(), with_turns(&mut model, &shown))],
            screens: Vec::new(),
        };
        let back: LastScreens = termada_proto::from_cbor(&last.encode().unwrap()).unwrap();
        let turns: Vec<TurnId> = back.machines[0].1.turns.keys().copied().collect();
        assert_eq!(turns, vec![ids[7]]);
        assert_eq!(model.turns.len(), 300);
    }
}
