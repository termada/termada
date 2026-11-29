//! Pasting this device's clipboard image into a pane on another machine:
//! the image is kept on the pane's machine and its path is pasted into
//! the pane. Input typed meanwhile
//! waits, so it reaches the pane after the path.

use std::time::{Duration, Instant};

use termada_proto::{ClientMsg, CommandId, InputEvent, Job, JobDone, PaneId};

use super::{App, JobFor};
use crate::conn::AppEvent;
use crate::machines;
use termada_link::clipboard::{self, Found};

/// How long input may wait on one paste.
const PASTE_WAIT: Duration = Duration::from_secs(30);

/// An image paste in progress.
#[derive(Debug)]
pub(super) struct Pasting {
    since: Instant,
    /// Input typed meanwhile, with the pane it was typed in.
    held: Vec<(PaneId, InputEvent)>,
}

impl App {
    /// Sends `input` to the focused pane, unless it pastes the clipboard's
    /// image into a pane on another machine.
    pub(super) fn forward_or_paste(&mut self, input: InputEvent) {
        let Some(pane) = self.view.focused() else {
            return;
        };
        if let Some(pasting) = &mut self.pasting {
            pasting.held.push((pane, input));
            return;
        }
        let trigger = match &input {
            InputEvent::Key(key) => self.view.keymap.is_image_paste(key),
            InputEvent::Paste(text) => text.is_empty(),
            _ => false,
        };
        let far = machines::of_pane(&self.machines, pane)
            .is_some_and(|m| self.machines[m].target.is_remote());
        if !(trigger && far) {
            self.forward(input);
            return;
        }
        let tx = self.tx.clone();
        let started = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                let found = clipboard::read_image();
                let _ = tx.send(AppEvent::ClipboardImage { pane, input, found });
            });
        match started {
            // The answer waits in the queue until this returns, so typing
            // is held from here.
            Ok(_) => {
                self.pasting = Some(Pasting {
                    since: Instant::now(),
                    held: Vec::new(),
                });
            }
            Err(e) => self.view.message = Some(format!("cannot read the clipboard: {e}")),
        }
    }

    /// The clipboard was read for a paste into `pane` that `input` asked
    /// for: an image goes to the pane's machine; none sends `input` on.
    pub(super) fn clipboard_read(&mut self, pane: PaneId, input: InputEvent, found: Found) {
        let image = match found {
            Found::Image(image) => image,
            Found::TooLarge => {
                self.view.message = Some(format!(
                    "the clipboard image is over {} MB",
                    clipboard::MAX_BYTES / 1_048_576
                ));
                return self.release();
            }
            Found::Nothing => {
                self.input(pane, input);
                return self.release();
            }
        };
        let Some(at) = machines::of_pane(&self.machines, pane) else {
            return self.release();
        };
        let machine = &self.machines[at];
        if machine.conn.is_none() {
            self.view.message = Some(format!("{} is not connected", machine.name()));
            return self.release();
        }
        let id = CommandId::new();
        let job = Job::PutAttachment {
            pane,
            name: format!("clipboard.{}", image.extension),
            bytes: image.bytes,
        };
        self.jobs.insert(id, (at, JobFor::Paste { pane }));
        self.send_to(at, &ClientMsg::Run { id, job });
        if self.machines[at].conn.is_none() {
            self.jobs.remove(&id);
            self.release();
        }
    }

    /// The pane's machine kept the image, or could not.
    pub(super) fn pasted(&mut self, pane: PaneId, result: Result<JobDone, String>) {
        match result {
            Ok(JobDone::File(path)) => {
                self.input(pane, InputEvent::Paste(path.to_string_lossy().into_owned()));
            }
            Ok(_) => {}
            Err(why) => self.view.message = Some(format!("cannot paste the image: {why}")),
        }
        self.release();
    }

    /// Machine `at` dropped: a paste waiting on it ends.
    pub(super) fn paste_lost(&mut self, at: usize) {
        let before = self.jobs.len();
        self.jobs
            .retain(|_, (m, what)| !(*m == at && matches!(what, JobFor::Paste { .. })));
        if self.jobs.len() != before {
            self.view.message = Some("the image was not pasted: the machine dropped".into());
            self.release();
        }
    }

    /// A paste that waited too long ends, so typing is not held for good.
    pub(super) fn paste_expired(&mut self) {
        if self
            .pasting
            .as_ref()
            .is_some_and(|p| p.since.elapsed() > PASTE_WAIT)
        {
            self.jobs
                .retain(|_, (_, what)| !matches!(what, JobFor::Paste { .. }));
            self.view.message = Some("the image was not pasted: no answer in 30 s".into());
            self.release();
        }
    }

    /// Ends the paste and sends the input typed meanwhile.
    fn release(&mut self) {
        for (pane, input) in self.pasting.take().map(|p| p.held).unwrap_or_default() {
            self.input(pane, input);
        }
    }
}
