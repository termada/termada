//! One-use screen state between cooperating daemons. The keeper buffers
//! everything after this frame until the next daemon takes the PTY.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(super) struct Frame {
    daemon: u32,
    keeper: u32,
    size: Size,
    pub alternate: bool,
    pub vt: String,
}

impl Actor {
    pub(super) fn handoff(&mut self, path: &Path) {
        if self.exit.is_some() || self.closing {
            return;
        }
        let Some(lines) = self.saved.as_ref().map(|s| s.lines) else {
            return;
        };
        if lines < usize::from(self.size.rows) {
            return;
        }
        if self.nudge_until.is_some() {
            let _ = termada_keeper::resize(
                self.master_fd,
                self.link.as_ref(),
                self.size.cols,
                self.size.rows,
            );
        }
        if let Err(error) = self.save_frame(path, lines) {
            tracing::warn!(pane = %self.pane, %error, "screen not saved for upgrade");
        }
    }

    fn save_frame(&mut self, path: &Path, lines: usize) -> io::Result<()> {
        let (start, end) = screen_span(&self.term, 0)
            .ok_or_else(|| io::Error::other("cannot read terminal dimensions"))?;
        let alternate = self.in_alt_screen();
        let mut vt = String::new();
        // For a shell, keep only the lines above the live grid as history.
        // The normal saved log also contains the prompt, which would duplicate it.
        if !alternate && start.1 > 0 {
            let lines = lines.saturating_sub(usize::from(self.size.rows));
            let first = start
                .1
                .saturating_sub(u32::try_from(lines).unwrap_or(u32::MAX));
            if first < start.1 {
                let text = self
                    .term
                    .read_text_screen((0, first), (end.0, start.1 - 1), false)
                    .map_err(ghostty_err)?;
                vt = history_input(&text, Start::Recovered, self.size);
            }
        }
        vt.push_str(&self.term.redraw(start, end).map_err(ghostty_err)?);
        // The formatter includes position and visibility, but not DECSCUSR.
        self.render.update(&self.term).map_err(ghostty_err)?;
        let cursor = self.render.cursor().map_err(ghostty_err)?;
        let shape = match cursor.visual_style {
            CursorVisualStyle::Block | CursorVisualStyle::BlockHollow => 1,
            CursorVisualStyle::Underline => 3,
            CursorVisualStyle::Bar => 5,
        } + u8::from(!cursor.blinking);
        vt.push_str(&format!("\x1b[{shape} q"));
        let frame = Frame {
            daemon: std::process::id(),
            keeper: self.keeper_pid,
            size: self.size,
            alternate,
            vt,
        };
        let mut bytes = Vec::new();
        ciborium::into_writer(&frame, &mut bytes).map_err(io::Error::other)?;
        termada_support::fs::write_private(path, &bytes)
    }
}

/// Consume the previous daemon's frame exactly once. Return None to request
/// a redraw if the keeper, size, or continuity of its output changed.
pub(super) fn take(
    files: &PaneFiles,
    pane: PaneId,
    adopted: &Adopted,
    size: Size,
    start: Start,
    saved: Option<&Saved>,
) -> Option<Frame> {
    let path = &files.frame;
    if start != Start::Recovered
        || adopted.dropped_bytes != 0
        || saved.is_none_or(|saved| saved.lines < usize::from(size.rows))
    {
        remove_kept(pane, path, "screen handoff");
        return None;
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            remove_kept(pane, path, "screen handoff");
            tracing::warn!(%pane, %error, "screen handoff unreadable");
            return None;
        }
    };
    remove_kept(pane, path, "screen handoff");
    match ciborium::from_reader::<Frame, _>(bytes.as_slice()) {
        Ok(frame)
            if Some(frame.daemon) == files.previous_daemon
                && frame.keeper == adopted.keeper_pid
                && frame.size == size =>
        {
            Some(frame)
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(%pane, %error, "invalid screen handoff");
            None
        }
    }
}
