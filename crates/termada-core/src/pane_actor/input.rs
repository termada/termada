//! What goes to the program: keys, focus, pastes and waiting text.

use super::*;

impl Actor {
    pub(super) fn encode(&mut self, input: &InputEvent) -> Vec<u8> {
        match input {
            InputEvent::Key(key) => keys::encode_key(&mut self.encoder, &self.term, key),
            InputEvent::Mouse(m) => {
                if self.term.mouse_tracking_enabled().unwrap_or(false) {
                    keys::encode_mouse(&self.term, m)
                } else {
                    Vec::new()
                }
            }
            InputEvent::Paste(text) => {
                if self.term.mode_get(MODE_BRACKETED_PASTE).unwrap_or(false) {
                    bracketed(text)
                } else {
                    text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
                }
            }
            InputEvent::Focus(gained) => {
                if self.listens_for_focus() {
                    let event = if *gained {
                        FocusEvent::Gained
                    } else {
                        FocusEvent::Lost
                    };
                    ghostty_vt::encode_focus(event).unwrap_or_default()
                } else {
                    Vec::new()
                }
            }
        }
    }

    pub(super) fn listens_for_focus(&self) -> bool {
        self.term.mode_get(MODE_FOCUS_EVENT).unwrap_or(false)
    }

    /// Tells the program it gained or lost focus, when it asked to hear.
    pub(super) fn write_focus(&mut self, gained: bool) {
        self.focused = gained;
        let bytes = self.encode(&InputEvent::Focus(gained));
        self.write(&bytes);
    }

    pub(super) fn typing_paused(&self) -> bool {
        self.typed_at.is_none_or(|t| t.elapsed() >= TYPING_PAUSE)
    }

    /// Types sent text that was waiting, once the user has paused.
    pub(super) fn release_text(&mut self) {
        if self.typing_paused() {
            self.type_waiting_text();
        }
    }

    /// Types every waiting text, oldest first.
    pub(super) fn type_waiting_text(&mut self) {
        while let Some(text) = self.waiting_text.pop_front() {
            self.write(text.as_bytes());
        }
    }

    pub(super) fn write(&mut self, bytes: &[u8]) {
        if self.master.is_none() || self.exit.is_some() {
            return;
        }
        if self.outbox.len().saturating_add(bytes.len()) > OUTBOX_LIMIT {
            tracing::warn!(
                pane = %self.pane,
                bytes = bytes.len(),
                "input dropped: the program is not reading its input"
            );
            return;
        }
        self.outbox.extend(bytes);
        self.flush_outbox();
    }

    pub(super) fn flush_outbox(&mut self) {
        let Some(master) = self.master.as_mut() else {
            self.outbox.clear();
            return;
        };
        while !self.outbox.is_empty() {
            let (front, _) = self.outbox.as_slices();
            match master.write(front) {
                Ok(0) => break,
                Ok(n) => {
                    self.outbox.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    self.outbox.clear();
                    break;
                }
            }
        }
    }
}
