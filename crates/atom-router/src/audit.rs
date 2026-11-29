use atom_core::Version;

use crate::{
    client::ClientId,
    journal::{MoveId, MoveStep},
};

/// Something the audit log records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditEvent {
    /// A schema version was written to the store.
    Version(Version),
    /// A client installed a version.
    Ack { client: ClientId, version: Version },
    /// A move reached a step.
    Move { id: MoveId, step: MoveStep },
}

/// One line of the audit log, with the time the router gave it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub at_ms: u64,
    pub event: AuditEvent,
}

const KIND_VERSION: u8 = 0;
const KIND_ACK: u8 = 1;
const KIND_MOVE: u8 = 2;

impl AuditEvent {
    #[must_use]
    pub fn to_parts(self) -> (u8, u64, u64) {
        match self {
            Self::Version(version) => (KIND_VERSION, version.0, 0),
            Self::Ack { client, version } => (KIND_ACK, client.0, version.0),
            Self::Move { id, step } => (KIND_MOVE, id.0, u64::from(step.code())),
        }
    }

    #[must_use]
    pub fn from_parts(kind: u8, first: u64, second: u64) -> Option<Self> {
        match kind {
            KIND_VERSION => Some(Self::Version(Version(first))),
            KIND_ACK => Some(Self::Ack {
                client: ClientId(first),
                version: Version(second),
            }),
            KIND_MOVE => Some(Self::Move {
                id: MoveId(first),
                step: MoveStep::from_code(u8::try_from(second).ok()?)?,
            }),
            _ => None,
        }
    }
}
