//! The message strip beside an agent pane: its chat from the daemon,
//! pointing at and clicking its bars, and the jump that scrolls a message
//! into view.

use std::hash::{DefaultHasher, Hash, Hasher};

use ratatui::layout::{Position, Rect};
use termada_proto::{
    CommandError, InputEvent, Mods, MouseButton, MouseInput, MouseKind, PaneId, QueryReply,
};

use super::Effect;
use crate::draw::{self, jumps as strip};
use crate::jumps::{current, key, step};
use crate::view::{ClientView, Jump};

/// A jump gives up after this long, leaving the view where it got to.
const JUMP_FOR_MS: i64 = 8_000;
/// Or after this many wheel steps.
const JUMP_STEPS: u32 = 400;
/// A screen unchanged this long after wheel steps is at the end of the
/// chat, so the jump stops there.
const STILL_MS: i64 = 600;
/// The least time between one set of wheel steps and the next.
const SETTLE_MS: i64 = 40;

/// Takes the daemon's answer to a chat query for `pane`.
pub fn on_chat(view: &mut ClientView, pane: PaneId, result: Result<QueryReply, CommandError>) {
    let Some(chat) = view.chats.get_mut(&pane) else {
        return;
    };
    chat.waiting = false;
    let Ok(QueryReply::Chat(messages)) = result else {
        return;
    };
    if chat.messages != messages {
        // A message from before a compaction is not on screen to match.
        chat.keys = messages
            .iter()
            .map(|m| {
                if m.compacted {
                    String::new()
                } else {
                    key(&m.prompt)
                }
            })
            .collect();
        chat.hover = chat.hover.filter(|&i| i < messages.len());
        chat.current = chat.current.filter(|&i| i < messages.len());
        chat.messages = messages;
    }
}

/// Starts scrolling `pane` until message `target` shows near the top.
pub fn start(view: &mut ClientView, pane: PaneId, target: usize) {
    // A message from before a compaction is no longer on screen.
    let gone = view
        .chats
        .get(&pane)
        .and_then(|c| c.messages.get(target))
        .is_some_and(|m| m.compacted);
    if gone {
        return;
    }
    view.jump = Some(Jump {
        pane,
        target,
        started_ms: view.now_ms,
        steps: 0,
        sent: None,
    });
}

/// Notes the message each shown agent pane shows first and takes the jump's
/// next steps.
pub fn tick(view: &mut ClientView, area: Rect) -> Vec<Effect> {
    let r = draw::regions(view, area);
    let programs = draw::pane_rects(view, r.panes);
    for &(pane, program) in &programs {
        let Some(chat) = view.chats.get(&pane) else {
            continue;
        };
        let first = strip::seen(view, pane, chat, program).first().map(|s| s.0);
        if let Some(chat) = view.chats.get_mut(&pane)
            && first.is_some()
        {
            chat.current = first;
        }
    }
    let Some(jump) = view.jump.clone() else {
        return Vec::new();
    };
    let stop = |view: &mut ClientView| {
        view.jump = None;
        Vec::new()
    };
    let now = view.now_ms;
    let Some(&(_, program)) = programs.iter().find(|(p, _)| *p == jump.pane) else {
        return stop(view);
    };
    if now - jump.started_ms > JUMP_FOR_MS || jump.steps >= JUMP_STEPS {
        return stop(view);
    }
    let (Some(screen), Some(chat)) = (view.screens.get(&jump.pane), view.chats.get(&jump.pane))
    else {
        return stop(view);
    };
    let (_, oy) = draw::pan(screen, program);
    let mut hasher = DefaultHasher::new();
    for row in screen
        .rows
        .iter()
        .skip(usize::from(oy))
        .take(usize::from(program.height))
    {
        crate::select::row_text(row).0.hash(&mut hasher);
    }
    let hash = hasher.finish();
    match jump.sent {
        Some((before, at)) if before == hash => {
            return if now - at >= STILL_MS {
                stop(view)
            } else {
                Vec::new()
            };
        }
        Some((_, at)) if now - at < SETTLE_MS => return Vec::new(),
        _ => {}
    }
    let seen = strip::seen(view, jump.pane, chat, program);
    let cur = current(&seen, chat.current, chat.messages.len());
    let Some((up, count)) = step(jump.target, &seen, program.height, cur) else {
        return stop(view);
    };
    let effects = if screen.mouse_tracking {
        let wheel = InputEvent::Mouse(MouseInput {
            kind: if up {
                MouseKind::ScrollUp
            } else {
                MouseKind::ScrollDown
            },
            col: program.width / 2,
            row: program.height / 2,
            mods: Mods::NONE,
        });
        (0..count)
            .map(|_| Effect::Input(jump.pane, wheel.clone()))
            .collect()
    } else {
        let lines =
            i32::from(view.config.config.ui.mouse_scroll_lines) * i32::try_from(count).unwrap_or(1);
        vec![Effect::Scroll(jump.pane, if up { lines } else { -lines })]
    };
    view.jump = Some(Jump {
        steps: jump.steps + count,
        sent: Some((hash, now)),
        ..jump
    });
    effects
}

/// The pointer on a strip: moving over it points at the nearest bar, a
/// click on a bar or its card jumps there, and the arrows jump to the
/// previous and next message. Moving off it lets go. `None` leaves the
/// event to the rest of the screen.
pub fn mouse(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let moved = kind == MouseKind::Moved;
    let click = kind == MouseKind::Down(MouseButton::Left);
    if !moved && !click {
        return None;
    }
    let r = draw::regions(view, area);
    let mut hit = None;
    for (pane, rect) in draw::pane_areas(view, r.panes) {
        let Some(chat) = draw::strip_chat(view, pane, rect) else {
            continue;
        };
        let n = chat.messages.len();
        let on_strip = at.y >= rect.y
            && at.y < rect.y + rect.height
            && at.x >= rect.x
            && at.x < rect.x + strip::WIDTH;
        let on_card = chat
            .hover
            .and_then(|i| strip::card(rect, chat, i))
            .is_some_and(|(card, _)| card.contains(at));
        if !on_strip && !on_card {
            continue;
        }
        let row = at.y - rect.y;
        let (above, below) = strip::arrow_rows(n, rect.height);
        let on_arrow = on_strip
            && !on_card
            && chat.hover.is_some()
            && (Some(row) == above || Some(row) == below);
        let seen = strip::seen(view, pane, chat, strip::program(rect));
        let cur = current(&seen, chat.current, n);
        let target = if on_card {
            chat.hover
        } else if on_arrow && Some(row) == above {
            cur.checked_sub(1)
        } else if on_arrow {
            Some(cur + 1).filter(|&i| i < n)
        } else {
            nearest(&strip::tick_rows(n, rect.height), row)
        };
        hit = Some((pane, on_card || on_arrow, target));
        break;
    }
    let Some((pane, keep_hover, target)) = hit else {
        // Off every strip: let go of any bar pointed at.
        for chat in view.chats.values_mut() {
            chat.hover = None;
        }
        return None;
    };
    if moved {
        if !keep_hover {
            // One card at a time: pointing at this strip lets go of others.
            for (id, chat) in &mut view.chats {
                chat.hover = if *id == pane { target } else { None };
            }
        }
        return Some(Vec::new());
    }
    if let Some(target) = target {
        start(view, pane, target);
    }
    Some(Vec::new())
}

/// For the wheel over a message strip, the column of the program beside
/// it, where the wheel goes instead.
pub fn beside_strip(view: &ClientView, area: Rect, at: Position, kind: MouseKind) -> Option<u16> {
    if !matches!(kind, MouseKind::ScrollUp | MouseKind::ScrollDown) {
        return None;
    }
    let r = draw::regions(view, area);
    draw::pane_areas(view, r.panes)
        .into_iter()
        .filter(|(pane, rect)| draw::strip_chat(view, *pane, *rect).is_some())
        .map(|(_, rect)| rect)
        .find(|rect| rect.contains(at) && at.x < rect.x + strip::WIDTH)
        .map(|rect| rect.x + strip::WIDTH)
}

/// The bar nearest `row`.
fn nearest(rows: &[u16], row: u16) -> Option<usize> {
    rows.iter()
        .enumerate()
        .min_by_key(|(_, r)| r.abs_diff(row))
        .map(|(i, _)| i)
}
