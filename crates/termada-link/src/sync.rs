//! The device's half of screen state sync: frames come as datagrams or
//! on short streams, in any order; only one newer than what was passed
//! on for its pane goes to the client.

use std::collections::HashMap;

use termada_proto::{PaneId, ScreenFrame};

/// The newest frame passed on for each pane.
#[derive(Debug, Default)]
pub struct FrameFilter {
    newest: HashMap<PaneId, u64>,
}

impl FrameFilter {
    /// True when `frame` should reach the client: newer than the last one
    /// passed on for its pane, and either a whole screen or a diff from a
    /// frame the client already has.
    pub fn accept(&mut self, frame: &ScreenFrame) -> bool {
        let newest = self.newest.get(&frame.pane).copied().unwrap_or(0);
        let fits = frame.number > newest && (frame.full || frame.base <= newest && frame.base > 0);
        if fits {
            self.newest.insert(frame.pane, frame.number);
        }
        fits
    }
}

#[cfg(test)]
mod tests {
    use termada_proto::{CursorState, Size};

    use super::*;

    fn frame(pane: PaneId, number: u64, base: u64) -> ScreenFrame {
        ScreenFrame {
            pane,
            size: Size { cols: 10, rows: 2 },
            full: base == 0,
            rows: Vec::new(),
            wrapped_rows: Vec::new(),
            cursor: CursorState::default(),
            title: None,
            mouse_tracking: false,
            scroll_offset: 0,
            exited: None,
            history: 0,
            alt_screen: false,
            reflow_alt: false,
            images: Vec::new(),
            number,
            base,
        }
    }

    #[test]
    fn a_frame_older_than_one_passed_on_is_dropped() {
        let pane = PaneId::new();
        let mut filter = FrameFilter::default();
        assert!(filter.accept(&frame(pane, 1, 0)));
        assert!(filter.accept(&frame(pane, 3, 1)));
        assert!(!filter.accept(&frame(pane, 2, 1)), "late");
        assert!(!filter.accept(&frame(pane, 3, 1)), "again");
        assert!(filter.accept(&frame(pane, 4, 1)));
    }

    #[test]
    fn panes_are_counted_apart() {
        let (a, b) = (PaneId::new(), PaneId::new());
        let mut filter = FrameFilter::default();
        assert!(filter.accept(&frame(a, 5, 0)));
        assert!(filter.accept(&frame(b, 2, 0)));
    }

    #[test]
    fn a_diff_from_a_frame_never_passed_on_is_dropped() {
        let pane = PaneId::new();
        let mut filter = FrameFilter::default();
        assert!(!filter.accept(&frame(pane, 4, 3)), "no frame 3 here");
        assert!(filter.accept(&frame(pane, 5, 0)));
        assert!(filter.accept(&frame(pane, 7, 5)));
    }
}
