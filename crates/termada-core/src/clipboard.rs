//! Sends what programs here copy to the window someone is using from
//! another machine. Agents copy with the desktop's own tool (`wl-copy`,
//! `pbcopy`), so a copy lands on this machine's clipboard, which a window
//! over Termada Link, ssh, or mosh never sees. For a while after such a
//! window types or clicks, this machine's clipboard is read a few times a
//! second, and new text goes to that window as `ServerMsg::Clipboard`,
//! which puts it on the clipboard where its screen is. Typing at this
//! machine ends that, so copies made here stay here.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use termada_proto::{PaneId, ServerMsg};
use tokio::sync::{Notify, mpsc};

/// How long after typing from elsewhere the clipboard is watched.
const WATCH_FOR: Duration = Duration::from_secs(30);
/// How often the clipboard is read meanwhile.
const EVERY: Duration = Duration::from_millis(300);

/// A window whose screen is on another machine, and when it last typed.
#[derive(Debug, Clone)]
struct Away {
    pane: PaneId,
    out: mpsc::Sender<ServerMsg>,
    at: Instant,
}

/// The window typed from last, when its screen is on another machine.
#[derive(Debug, Default)]
pub struct Relay {
    last: Mutex<Option<Away>>,
    typed: Notify,
}

impl Relay {
    /// Notes typing into `pane` from a window whose outbox is `away` when
    /// its screen is on another machine, or `None` when it is here.
    pub fn typed(&self, pane: PaneId, away: Option<&mpsc::Sender<ServerMsg>>) {
        let next = away.map(|out| Away {
            pane,
            out: out.clone(),
            at: Instant::now(),
        });
        let watch = next.is_some();
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = next;
        if watch {
            self.typed.notify_one();
        }
    }

    /// The window to send copies to, while it is still watched for.
    fn watching(&self) -> Option<Away> {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.clone()
            .filter(|a| a.at.elapsed() < WATCH_FOR && !a.out.is_closed())
    }
}

/// Watches this machine's clipboard for `relay` until the daemon stops.
/// The first read after typing starts is what was there before; only a
/// change after it is sent.
pub async fn run(relay: Arc<Relay>) {
    let mut before: Option<Option<String>> = None;
    loop {
        let Some(away) = relay.watching() else {
            before = None;
            relay.typed.notified().await;
            continue;
        };
        let now = tokio::task::spawn_blocking(termada_link::clipboard::read_text)
            .await
            .ok()
            .flatten();
        if let (Some(seen), Some(text)) = (&before, &now)
            && seen.as_ref() != Some(text)
        {
            let msg = ServerMsg::Clipboard {
                pane: away.pane,
                text: text.clone(),
            };
            let _ = away.out.send(msg).await;
        }
        before = Some(now);
        tokio::time::sleep(EVERY).await;
    }
}
