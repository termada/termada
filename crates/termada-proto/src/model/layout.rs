//! How panes are arranged in a tab.

use super::*;

/// The direction of a split.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitDirection {
    /// Panes next to each other (`prefix+v`).
    SideBySide,
    /// Panes above each other (`prefix+minus`).
    Stacked,
}

/// A direction on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    /// Left.
    Left,
    /// Right.
    Right,
    /// Up.
    Up,
    /// Down.
    Down,
}

/// A binary split tree of panes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    /// One pane filling the area.
    Pane(PaneId),
    /// Two areas divided at `ratio_permille` of the width or height.
    Split {
        /// Direction of the division.
        direction: SplitDirection,
        /// Share of the first child, in thousandths (100 to 900).
        ratio_permille: u16,
        /// The left or top child.
        a: Box<Layout>,
        /// The right or bottom child.
        b: Box<Layout>,
    },
}

/// The smallest and largest share a split child keeps.
pub(super) const RATIO_MIN: u16 = 100;

pub(super) const RATIO_MAX: u16 = 900;

/// A split's share given as a fraction of one, as a Herdr session saves it, in
/// thousandths, kept within the 100 to 900 a split allows; a share that is
/// not a number splits evenly.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 100..=900 first"
)]
pub fn split_permille(fraction: f32) -> u16 {
    if !fraction.is_finite() {
        return 500;
    }
    (fraction * 1000.0)
        .round()
        .clamp(f32::from(RATIO_MIN), f32::from(RATIO_MAX)) as u16
}

impl Layout {
    /// Panes in reading order (left to right, top to bottom).
    pub fn panes(&self) -> Vec<PaneId> {
        match self {
            Self::Pane(id) => vec![*id],
            Self::Split { a, b, .. } => {
                let mut out = a.panes();
                out.extend(b.panes());
                out
            }
        }
    }

    /// True when the layout shows `pane`.
    pub fn contains(&self, pane: PaneId) -> bool {
        match self {
            Self::Pane(id) => *id == pane,
            Self::Split { a, b, .. } => a.contains(pane) || b.contains(pane),
        }
    }

    /// This layout with `target` split in two, `new` taking the right or
    /// bottom half. `None` when `target` is not in the layout.
    pub fn split(&self, target: PaneId, new: PaneId, direction: SplitDirection) -> Option<Self> {
        match self {
            Self::Pane(id) if *id == target => Some(Self::Split {
                direction,
                ratio_permille: 500,
                a: Box::new(Self::Pane(target)),
                b: Box::new(Self::Pane(new)),
            }),
            Self::Pane(_) => None,
            Self::Split {
                direction: d,
                ratio_permille,
                a,
                b,
            } => {
                if let Some(a2) = a.split(target, new, direction) {
                    Some(Self::Split {
                        direction: *d,
                        ratio_permille: *ratio_permille,
                        a: Box::new(a2),
                        b: b.clone(),
                    })
                } else {
                    b.split(target, new, direction).map(|b2| Self::Split {
                        direction: *d,
                        ratio_permille: *ratio_permille,
                        a: a.clone(),
                        b: Box::new(b2),
                    })
                }
            }
        }
    }

    /// This layout without `target`; its sibling takes the space. `None`
    /// when nothing is left.
    pub fn without(&self, target: PaneId) -> Option<Self> {
        match self {
            Self::Pane(id) if *id == target => None,
            Self::Pane(_) => Some(self.clone()),
            Self::Split {
                direction,
                ratio_permille,
                a,
                b,
            } => match (a.without(target), b.without(target)) {
                (Some(a2), Some(b2)) => Some(Self::Split {
                    direction: *direction,
                    ratio_permille: *ratio_permille,
                    a: Box::new(a2),
                    b: Box::new(b2),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    /// This layout with panes `x` and `y` exchanging places.
    pub fn swapped(&self, x: PaneId, y: PaneId) -> Self {
        match self {
            Self::Pane(id) if *id == x => Self::Pane(y),
            Self::Pane(id) if *id == y => Self::Pane(x),
            Self::Pane(_) => self.clone(),
            Self::Split {
                direction,
                ratio_permille,
                a,
                b,
            } => Self::Split {
                direction: *direction,
                ratio_permille: *ratio_permille,
                a: Box::new(a.swapped(x, y)),
                b: Box::new(b.swapped(x, y)),
            },
        }
    }

    /// This layout with the split that holds `pane` itself turned the other
    /// way: side by side becomes stacked and back. A lone pane stays.
    pub fn flipped(&self, pane: PaneId) -> Self {
        let Self::Split {
            direction,
            ratio_permille,
            a,
            b,
        } = self
        else {
            return self.clone();
        };
        let holds = |child: &Self| matches!(child, Self::Pane(id) if *id == pane);
        let direction = if holds(a) || holds(b) {
            match direction {
                SplitDirection::SideBySide => SplitDirection::Stacked,
                SplitDirection::Stacked => SplitDirection::SideBySide,
            }
        } else {
            *direction
        };
        Self::Split {
            direction,
            ratio_permille: *ratio_permille,
            a: Box::new(a.flipped(pane)),
            b: Box::new(b.flipped(pane)),
        }
    }

    /// This layout with `new` put on `side` of `target`, the two sharing
    /// `target`'s place half and half. `None` when `target` is not in the
    /// layout.
    pub fn beside(&self, target: PaneId, new: PaneId, side: Direction) -> Option<Self> {
        let direction = match side {
            Direction::Left | Direction::Right => SplitDirection::SideBySide,
            Direction::Up | Direction::Down => SplitDirection::Stacked,
        };
        let split = self.split(target, new, direction)?;
        Some(match side {
            Direction::Right | Direction::Down => split,
            Direction::Left | Direction::Up => split.swapped(target, new),
        })
    }

    /// This layout with the divider between panes `x` and `y`, the split
    /// holding one on each side, at `ratio_permille` (kept within 100 to
    /// 900). `None` when no split divides them.
    pub fn with_ratio_between(&self, x: PaneId, y: PaneId, ratio_permille: u16) -> Option<Self> {
        let Self::Split {
            direction,
            ratio_permille: ratio,
            a,
            b,
        } = self
        else {
            return None;
        };
        let divides = (a.contains(x) && b.contains(y)) || (a.contains(y) && b.contains(x));
        let (a, b, ratio) = if divides {
            (
                a.clone(),
                b.clone(),
                ratio_permille.clamp(RATIO_MIN, RATIO_MAX),
            )
        } else if let Some(a2) = a.with_ratio_between(x, y, ratio_permille) {
            (Box::new(a2), b.clone(), *ratio)
        } else {
            (
                a.clone(),
                Box::new(b.with_ratio_between(x, y, ratio_permille)?),
                *ratio,
            )
        };
        Some(Self::Split {
            direction: *direction,
            ratio_permille: ratio,
            a,
            b,
        })
    }

    /// This layout with every split sized so the panes along its axis get
    /// equal shares: a split's first side gets its share of those panes.
    pub fn evened(&self) -> Self {
        let Self::Split {
            direction, a, b, ..
        } = self
        else {
            return self.clone();
        };
        let (first, second) = (a.span(*direction), b.span(*direction));
        let share = u32::from(first) * 1000 / u32::from(first + second);
        Self::Split {
            direction: *direction,
            ratio_permille: u16::try_from(share)
                .unwrap_or(RATIO_MAX)
                .clamp(RATIO_MIN, RATIO_MAX),
            a: Box::new(a.evened()),
            b: Box::new(b.evened()),
        }
    }

    /// How many panes sit side by side (or stacked) across this layout
    /// along `direction`'s axis.
    pub(super) fn span(&self, direction: SplitDirection) -> u16 {
        match self {
            Self::Pane(_) => 1,
            Self::Split {
                direction: d, a, b, ..
            } if *d == direction => a.span(direction).saturating_add(b.span(direction)),
            Self::Split { a, b, .. } => a.span(direction).max(b.span(direction)),
        }
    }

    /// This layout with the divider nearest to `pane` along `toward`'s axis
    /// moved by `step_permille`. Right and Down move it right or down.
    pub fn resized(&self, pane: PaneId, toward: Direction, step_permille: u16) -> Self {
        self.resize_inner(pane, toward, step_permille).0
    }

    pub(super) fn resize_inner(&self, pane: PaneId, toward: Direction, step: u16) -> (Self, bool) {
        let Self::Split {
            direction,
            ratio_permille,
            a,
            b,
        } = self
        else {
            return (self.clone(), false);
        };
        if !self.contains(pane) {
            return (self.clone(), false);
        }
        let (a2, done_a) = a.resize_inner(pane, toward, step);
        let (b2, done_b) = b.resize_inner(pane, toward, step);
        let mut ratio = *ratio_permille;
        let axis_matches = matches!(
            (direction, toward),
            (
                SplitDirection::SideBySide,
                Direction::Left | Direction::Right
            ) | (SplitDirection::Stacked, Direction::Up | Direction::Down)
        );
        let done = done_a || done_b;
        if !done && axis_matches {
            ratio = match toward {
                Direction::Right | Direction::Down => ratio.saturating_add(step).min(RATIO_MAX),
                Direction::Left | Direction::Up => ratio.saturating_sub(step).max(RATIO_MIN),
            };
        }
        (
            Self::Split {
                direction: *direction,
                ratio_permille: ratio,
                a: Box::new(a2),
                b: Box::new(b2),
            },
            done || axis_matches,
        )
    }
}
