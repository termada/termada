//! Screen frames for one client: the rows a client lacks, diffed against
//! what it is known to have. On a stream that is the last frame sent; over
//! Termada Link datagrams it is the last frame the device acknowledged, so
//! a lost frame is never resent and the next one carries the newest
//! screen.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use termada_proto::{LinkDatagram, PaneId, ScreenFrame, ServerMsg, from_cbor, to_packed_cbor};
use tokio::sync::{broadcast, mpsc};

use crate::pane_actor::{PaneHandle, PaneScreen, PaneSignal};

/// The most frames a stream client is sent each second.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// The slowest pace a linked device is sent new frames at.
const SLOWEST_PACE: Duration = Duration::from_millis(250);
/// The shortest and longest wait before an unacknowledged frame is
/// replaced by a fresh one.
const REPLACE_AFTER: (Duration, Duration) = (Duration::from_millis(50), Duration::from_secs(1));
/// Unacknowledged frames remembered per pane.
const SENT_KEPT: usize = 64;
/// Acknowledgements waiting for the panes' senders.
const ACKS: usize = 256;

/// The rows a client has: which screen generation, and each row's version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    generation: Option<u64>,
    versions: Vec<u64>,
}

impl Shown {
    /// What a client has once it applied a frame of `screen`.
    pub(crate) fn of(screen: &PaneScreen) -> Self {
        Self {
            generation: Some(screen.generation),
            versions: screen.row_versions.clone(),
        }
    }

    /// The frame that brings a client holding `self` to `screen`: the rows
    /// changed since, or every row after a resize. Unnumbered.
    pub(crate) fn frame(&self, pane: PaneId, screen: &PaneScreen) -> ScreenFrame {
        let full =
            self.generation != Some(screen.generation) || self.versions.len() != screen.rows.len();
        let rows = screen
            .rows
            .iter()
            .zip(&screen.row_versions)
            .enumerate()
            .filter(|&(y, (_, &version))| full || version > self.versions[y])
            .map(|(y, (row, _))| (u16::try_from(y).unwrap_or(u16::MAX), (**row).clone()))
            .collect();
        let wrapped_rows = screen
            .row_wrapped
            .iter()
            .enumerate()
            .filter(|&(_, &w)| w)
            .map(|(y, _)| u16::try_from(y).unwrap_or(u16::MAX))
            .collect();
        ScreenFrame {
            pane,
            size: screen.size,
            full,
            rows,
            wrapped_rows,
            cursor: screen.cursor,
            title: screen.title.clone(),
            mouse_tracking: screen.mouse_tracking,
            scroll_offset: screen.scroll_offset,
            exited: screen.exited,
            history: screen.history,
            alt_screen: screen.alt_screen,
            reflow_alt: screen.reflow_alt,
            images: screen.images.clone(),
            number: 0,
            base: 0,
        }
    }
}

/// The datagram side of one Termada Link connection: frame numbers that
/// rise across all its panes, and the device's acknowledgements.
#[derive(Debug, Clone)]
pub(crate) struct Datagrams {
    conn: quinn::Connection,
    acks: broadcast::Sender<(PaneId, u64)>,
    numbers: Arc<AtomicU64>,
}

impl Datagrams {
    pub(crate) fn new(conn: quinn::Connection) -> Self {
        Self {
            conn,
            acks: broadcast::channel(ACKS).0,
            numbers: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Hands the device's acknowledgements to the panes' senders until the
    /// connection ends.
    pub(crate) async fn read_acks(self) {
        while let Ok(datagram) = self.conn.read_datagram().await {
            if let Ok(LinkDatagram::Ack { pane, number }) = from_cbor(&datagram) {
                let _ = self.acks.send((pane, number));
            }
        }
    }

    /// Sends one frame: as a datagram when it fits, else on its own stream.
    async fn send(&self, frame: ScreenFrame) -> Result<(), ()> {
        let datagram = LinkDatagram::Frame(frame);
        let body = to_packed_cbor(&datagram).map_err(drop)?;
        if self
            .conn
            .max_datagram_size()
            .is_some_and(|max| body.len() <= max)
        {
            match self.conn.send_datagram(body.clone().into()) {
                Ok(()) => return Ok(()),
                Err(quinn::SendDatagramError::ConnectionLost(_)) => return Err(()),
                // The path shrank under it: the stream takes it.
                Err(_) => {}
            }
        }
        let mut stream = self.conn.open_uni().await.map_err(drop)?;
        stream.write_all(&body).await.map_err(drop)?;
        stream.finish().map_err(drop)
    }
}

/// Passes a bell or clipboard write to the client; false once the pane or
/// the client is gone.
async fn pass_signal(
    pane: PaneId,
    got: Result<PaneSignal, broadcast::error::RecvError>,
    out: &mpsc::Sender<ServerMsg>,
) -> bool {
    let msg = match got {
        Ok(PaneSignal::Bell) => ServerMsg::Bell { pane },
        Ok(PaneSignal::Clipboard(text)) => ServerMsg::Clipboard { pane, text },
        Err(broadcast::error::RecvError::Lagged(_)) => return true,
        Err(broadcast::error::RecvError::Closed) => return false,
    };
    out.send(msg).await.is_ok()
}

/// Sends one pane's frames on the client's stream: everything first, then
/// only rows newer than what was sent, at most 60 times a second.
pub(crate) async fn stream(handle: PaneHandle, pane: PaneId, out: mpsc::Sender<ServerMsg>) {
    let mut screen = handle.screen.clone();
    let mut signals = handle.signals.subscribe();
    let mut sent = Shown::default();
    loop {
        let current = Arc::clone(&screen.borrow_and_update());
        let frame = sent.frame(pane, &current);
        sent = Shown::of(&current);
        if out.send(ServerMsg::Frame(frame)).await.is_err() {
            return;
        }
        tokio::time::sleep(FRAME_INTERVAL).await;
        loop {
            tokio::select! {
                changed = screen.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    break;
                }
                got = signals.recv() => {
                    if !pass_signal(pane, got, &out).await {
                        return;
                    }
                }
            }
        }
    }
}

/// Sends one pane's frames to a linked device as datagrams, each a diff
/// against the newest frame it acknowledged. A new frame goes out at most
/// every half round trip; one left unacknowledged for two round trips is
/// replaced by a fresh one. Bells and clipboard writes stay on the stream.
pub(crate) async fn datagrams(
    handle: PaneHandle,
    pane: PaneId,
    link: Datagrams,
    out: mpsc::Sender<ServerMsg>,
) {
    let mut screen = handle.screen.clone();
    let mut signals = handle.signals.subscribe();
    let mut acks = link.acks.subscribe();
    let mut sent: VecDeque<(u64, Shown)> = VecDeque::new();
    let mut acked: Option<(u64, Shown)> = None;
    let mut last: Option<(Instant, u64, Arc<PaneScreen>)> = None;
    loop {
        let current = Arc::clone(&screen.borrow_and_update());
        let rtt = link.conn.rtt();
        let wait = match &last {
            None => Some(Duration::ZERO),
            Some((at, _, shown)) if !Arc::ptr_eq(shown, &current) => Some(
                (rtt / 2)
                    .clamp(FRAME_INTERVAL, SLOWEST_PACE)
                    .saturating_sub(at.elapsed()),
            ),
            Some((at, number, _)) if acked.as_ref().is_none_or(|(a, _)| a < number) => Some(
                (rtt * 2)
                    .clamp(REPLACE_AFTER.0, REPLACE_AFTER.1)
                    .saturating_sub(at.elapsed()),
            ),
            Some(_) => None,
        };
        if wait == Some(Duration::ZERO) {
            let number = link.numbers.fetch_add(1, Ordering::Relaxed) + 1;
            let (base, base_number) = match &acked {
                Some((n, shown)) => (shown.clone(), *n),
                None => (Shown::default(), 0),
            };
            let frame = ScreenFrame {
                number,
                base: base_number,
                ..base.frame(pane, &current)
            };
            if link.send(frame).await.is_err() {
                return;
            }
            sent.push_back((number, Shown::of(&current)));
            if sent.len() > SENT_KEPT {
                sent.pop_front();
            }
            last = Some((Instant::now(), number, current));
            continue;
        }
        let sleep = async {
            match wait {
                Some(w) => tokio::time::sleep(w).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = screen.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            got = signals.recv() => {
                if !pass_signal(pane, got, &out).await {
                    return;
                }
            }
            ack = acks.recv() => match ack {
                Ok((p, n)) if p == pane => {
                    if let Some(at) = sent.iter().position(|(m, _)| *m == n) {
                        let shown = sent[at].1.clone();
                        sent.drain(..=at);
                        acked = Some((n, shown));
                    }
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            },
            () = sleep => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use termada_proto::{Cell, CursorState, Size};

    use super::*;

    fn screen(versions: &[u64]) -> PaneScreen {
        let row = |y: usize| vec![Cell::blank(Default::default()); y + 1];
        PaneScreen {
            generation: 1,
            size: Size {
                cols: 4,
                rows: u16::try_from(versions.len()).unwrap(),
            },
            rows: (0..versions.len()).map(|y| Arc::new(row(y))).collect(),
            row_versions: versions.to_vec(),
            row_wrapped: vec![false; versions.len()],
            cursor: CursorState::default(),
            title: None,
            mouse_tracking: false,
            scroll_offset: 0,
            exited: None,
            history: 0,
            alt_screen: false,
            reflow_alt: false,
            images: Vec::new(),
        }
    }

    fn rows(frame: &ScreenFrame) -> Vec<u16> {
        frame.rows.iter().map(|(y, _)| *y).collect()
    }

    #[test]
    fn a_diff_from_an_older_frame_carries_every_row_changed_since() {
        let acked = Shown::of(&screen(&[1, 1, 1]));
        // Frame 2 carried row 0 and was lost; frame 3 changed row 2 too.
        let _lost = Shown::of(&screen(&[2, 1, 1]));
        let now = screen(&[2, 1, 3]);
        let frame = acked.frame(PaneId::new(), &now);
        assert!(!frame.full);
        assert_eq!(rows(&frame), vec![0, 2]);
    }

    #[test]
    fn nothing_known_sends_every_row() {
        let frame = Shown::default().frame(PaneId::new(), &screen(&[1, 1]));
        assert!(frame.full);
        assert_eq!(rows(&frame), vec![0, 1]);
    }
}
