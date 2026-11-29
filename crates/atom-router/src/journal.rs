use std::fmt::{self, Display, Formatter};

use atom_core::Lock;

/// One shard move, numbered by the router in the order they begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MoveId(pub u64);

impl Display for MoveId {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// How far a move has come. It only goes forward: `Copying`, `Locked`,
/// `UnlockSent`, `Done`, and a move that has not sent its unlock can be
/// `Aborted` instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStep {
    /// Rows are being copied and clients still write to the source.
    Copying,
    /// Every client holds writes to the area.
    Locked,
    /// The new schema is stored and the unlock is sent. The move can no longer be
    /// aborted, since the new schema may already be in use.
    UnlockSent,
    /// The source has been pruned.
    Done,
    /// Given up before the unlock was sent. The area is free again.
    Aborted,
}

impl MoveStep {
    /// Whether the move still holds its area.
    #[must_use]
    pub fn is_active(self) -> bool {
        matches!(self, Self::Copying | Self::Locked | Self::UnlockSent)
    }

    /// Whether a move can go from this step to `next`.
    #[must_use]
    pub fn can_become(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Copying, Self::Locked | Self::Aborted)
                | (Self::Locked, Self::UnlockSent | Self::Aborted)
                | (Self::UnlockSent, Self::Done)
        )
    }

    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Self::Copying => 0,
            Self::Locked => 1,
            Self::UnlockSent => 2,
            Self::Done => 3,
            Self::Aborted => 4,
        }
    }

    #[must_use]
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Copying),
            1 => Some(Self::Locked),
            2 => Some(Self::UnlockSent),
            3 => Some(Self::Done),
            4 => Some(Self::Aborted),
            _ => None,
        }
    }
}

/// A line of the move journal: what is locked, and the step the move has reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveRecord {
    pub id: MoveId,
    pub lock: Lock,
    pub step: MoveStep,
}
