//! Kitty graphics images from the panes, drawn by the terminal the window
//! runs in. The terminal is asked once whether it shows them; one that
//! does not answer, as under mosh or tmux, is never sent any. Each image's
//! pixels are asked of its pane's machine once per version and sent to the
//! terminal under a number of the window's own; after each frame every
//! placement is laid again whenever any moved, so the terminal shows
//! exactly what [`draw::images::shown`] works out.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine;
use ratatui::layout::Rect;
use termada_proto::{
    ClientMsg, CommandError, CommandId, ImageData, ImageFormat, PaneId, Query, QueryReply,
};

use super::{App, host_colors, now_ms};
use crate::control::QueryFor;
use crate::draw::images::{self, Shown};
use crate::layout::WidthClass;

/// Base64 characters in each piece an image is sent in, as the protocol
/// asks.
const CHUNK: usize = 4096;

/// True once anything was sent, so leaving the window deletes it.
static SENT_ANY: AtomicBool = AtomicBool::new(false);

/// What the terminal has of the panes' images.
#[derive(Debug, Default)]
pub(super) struct Graphics {
    /// Whether the terminal shows them; `None` until it answers.
    supported: Option<bool>,
    /// True once asked.
    asked: bool,
    /// Each image sent: its version and the terminal's number for it.
    sent: HashMap<(PaneId, u32), (u64, u32)>,
    /// Images asked for, by version, while that version is on a screen;
    /// each is asked for once, so one refused or come back as another
    /// version is not asked for every frame.
    asked_for: HashSet<(PaneId, u32, u64)>,
    /// What the terminal shows, with the screen size it was laid on.
    placed: Option<(Rect, Vec<(Shown, u32)>)>,
    /// The last number given to an image.
    last_id: u32,
}

impl App {
    /// Asks the terminal whether it shows Kitty graphics, once, while
    /// `[terminal] kitty_graphics` is on.
    pub(super) fn ask_graphics(&mut self) -> io::Result<()> {
        if self.graphics.asked
            || !self.view.term_caps.kitty_graphics
            || !self.view.config.config.terminal.kitty_graphics
        {
            return Ok(());
        }
        self.graphics.asked = true;
        host_colors::ask_graphics(now_ms())
    }

    /// The terminal's answer.
    pub(super) fn graphics_answer(&mut self, shows: bool) {
        self.graphics.supported = Some(shows);
    }

    /// The window was cleared and drawn whole, which may take the
    /// terminal's images with it.
    pub(super) fn graphics_cleared(&mut self) {
        self.graphics.placed = None;
    }

    /// Image `image`'s pixels came from pane `pane`'s machine.
    pub(super) fn image_came(
        &mut self,
        pane: PaneId,
        image: u32,
        result: Result<QueryReply, CommandError>,
    ) {
        let Ok(QueryReply::Image(Some(data))) = result else {
            // Kept as asked, so it is not asked for again until it changes.
            return;
        };
        let g = &mut self.graphics;
        let mut out = Vec::new();
        if let Some((_, old)) = g.sent.remove(&(pane, image)) {
            out.extend(delete_image(old));
        }
        g.last_id = g.last_id.checked_add(1).unwrap_or(1);
        let id = g.last_id;
        out.extend(transmit(id, &data));
        g.sent.insert((pane, image), (data.fingerprint, id));
        g.placed = None;
        if write(&out).is_ok() {
            SENT_ANY.store(true, Ordering::Relaxed);
        }
    }

    /// Lays the images of a frame just drawn on a screen `area` large,
    /// asking for those not yet sent and dropping those gone.
    pub(super) fn paint_images(&mut self, area: Rect) -> io::Result<()> {
        if self.graphics.supported != Some(true) {
            return Ok(());
        }
        let shown = if self.view.width_class == WidthClass::Phone {
            Vec::new()
        } else {
            images::shown(&self.view, area)
        };
        for s in &shown {
            let have = self.graphics.sent.get(&(s.pane, s.image)).map(|e| e.0);
            if have != Some(s.fingerprint)
                && self
                    .graphics
                    .asked_for
                    .insert((s.pane, s.image, s.fingerprint))
            {
                let id = CommandId::new();
                let (pane, image) = (s.pane, s.image);
                self.queries.insert(id, QueryFor::Image { pane, image });
                self.send(&ClientMsg::Query {
                    id,
                    query: Query::Image { pane, image },
                });
            }
        }
        let mut out = Vec::new();
        // Images no pane shows any longer are deleted with their pixels.
        let live: HashSet<(PaneId, u32, u64)> = self
            .view
            .screens
            .iter()
            .flat_map(|(pane, s)| s.images.iter().map(|p| (*pane, p.image, p.fingerprint)))
            .collect();
        self.graphics.asked_for.retain(|k| live.contains(k));
        self.graphics
            .sent
            .retain(|&(pane, image), &mut (fingerprint, id)| {
                let kept = live.contains(&(pane, image, fingerprint));
                if !kept {
                    out.extend(delete_image(id));
                }
                kept
            });
        let placing: Vec<(Shown, u32)> = shown
            .into_iter()
            .filter_map(|s| {
                let &(fingerprint, id) = self.graphics.sent.get(&(s.pane, s.image))?;
                (fingerprint == s.fingerprint).then_some((s, id))
            })
            .collect();
        let laid = Some((area, placing));
        if self.graphics.placed != laid || !out.is_empty() {
            out.extend(place(laid.as_ref().map_or(&[][..], |(_, p)| p)));
            self.graphics.placed = laid;
            write(&out)?;
        }
        Ok(())
    }
}

/// Deletes everything sent, for leaving the window.
pub(super) fn forget_all(out: &mut impl Write) {
    if SENT_ANY.swap(false, Ordering::Relaxed) {
        let _ = out.write_all(b"\x1b_Ga=d,d=A,q=2\x1b\\");
    }
}

/// The bytes that send `data` to the terminal as image `id`, in pieces.
fn transmit(id: u32, data: &ImageData) -> Vec<u8> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(&data.data);
    let head = match data.format {
        ImageFormat::Rgb => format!("a=t,i={id},f=24,s={},v={}", data.width, data.height),
        ImageFormat::Rgba => format!("a=t,i={id},f=32,s={},v={}", data.width, data.height),
        ImageFormat::Png => format!("a=t,i={id},f=100"),
    };
    let pieces: Vec<&[u8]> = encoded.as_bytes().chunks(CHUNK).collect();
    let mut out = Vec::with_capacity(encoded.len() + pieces.len() * 16 + head.len());
    for (n, piece) in pieces.iter().enumerate() {
        let more = u8::from(n + 1 < pieces.len());
        out.extend_from_slice(b"\x1b_G");
        if n == 0 {
            out.extend_from_slice(head.as_bytes());
            out.extend_from_slice(b",q=2,");
        }
        out.extend_from_slice(format!("m={more};").as_bytes());
        out.extend_from_slice(piece);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

/// The bytes that delete image `id` and its pixels.
fn delete_image(id: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").into_bytes()
}

/// The bytes that take every placement down and lay `placing`, leaving
/// the cursor where it was.
fn place(placing: &[(Shown, u32)]) -> Vec<u8> {
    let mut out = b"\x1b7\x1b_Ga=d,d=a,q=2\x1b\\".to_vec();
    for (n, (s, id)) in placing.iter().enumerate() {
        let [x, y, w, h] = s.source;
        out.extend_from_slice(
            format!(
                "\x1b[{};{}H\x1b_Ga=p,i={id},p={},x={x},y={y},w={w},h={h},c={},r={},z={},C=1,q=2\x1b\\",
                s.at.y + 1,
                s.at.x + 1,
                n + 1,
                s.at.width,
                s.at.height,
                s.z,
            )
            .as_bytes(),
        );
    }
    out.extend_from_slice(b"\x1b8");
    out
}

fn write(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout();
    out.write_all(bytes)?;
    out.flush()
}
