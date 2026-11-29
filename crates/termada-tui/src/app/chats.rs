//! Asking the daemons for the chats of the agent panes on screen, for
//! their message strips and the phone's chat list.

use termada_proto::{ClientMsg, CommandId, PaneId, Query};

use super::App;
use crate::control::QueryFor;
use crate::draw;
use crate::layout::WidthClass;
use crate::machines;

/// How often a shown agent pane's chat is asked for.
const CHAT_EVERY_MS: i64 = 2_000;
/// An answer awaited longer than this is given up on and asked again.
const CHAT_STALE_MS: i64 = 10_000;

impl App {
    /// Asks for the chat of each agent pane wide enough for a message
    /// strip (on a phone, the pane on screen), at most every
    /// [`CHAT_EVERY_MS`], of daemons that answer such questions.
    pub(super) fn ask_chats(&mut self) {
        let now = self.view.now_ms;
        let r = draw::regions(&self.view, self.area);
        let panes: Vec<PaneId> = if self.view.width_class == WidthClass::Phone {
            self.view.focused().into_iter().collect()
        } else {
            draw::pane_areas(&self.view, r.panes)
                .into_iter()
                .filter(|(_, rect)| rect.width >= draw::jumps::MIN_PANE_WIDTH && rect.height >= 6)
                .map(|(pane, _)| pane)
                .collect()
        };
        for pane in panes {
            let agent = self
                .view
                .model
                .session_in(pane)
                .is_some_and(|s| s.agent.is_some());
            let Some(at) = machines::of_pane(&self.machines, pane) else {
                continue;
            };
            if !agent || self.machines[at].conn.is_none() {
                continue;
            }
            let chat = self.view.chats.entry(pane).or_default();
            let since = now - chat.asked_ms;
            let due = since >= CHAT_EVERY_MS && (!chat.waiting || since >= CHAT_STALE_MS);
            if !due {
                continue;
            }
            chat.asked_ms = now;
            chat.waiting = true;
            let id = CommandId::new();
            self.queries.insert(id, QueryFor::Chat { pane });
            self.send_to(
                at,
                &ClientMsg::Query {
                    id,
                    query: Query::Chat { pane },
                },
            );
        }
    }
}
