use atom_core::{Schema, Version};

use crate::{audit::AuditEntry, journal::MoveRecord};

mod error;
mod memory;
mod sqlite;
pub use error::{Error, Result};
pub use memory::MemoryStore;
pub use sqlite::SqliteStore;

/// Where the router keeps what must survive a restart: every schema version, the
/// move journal and the audit log.
///
/// A write returns only when it is stored, so the router can write a version
/// before it sends it. A write that also logs an event does both or neither.
pub trait Store {
    /// The newest schema, or `None` if nothing was ever written. A store that
    /// holds a schema that cannot be read is an error, never `None`, because an
    /// empty router would forget every database and version.
    fn latest_schema(&self) -> Result<Option<Schema>>;

    /// The version of the newest schema, without reading the schema.
    fn latest_version(&self) -> Result<Option<Version>>;

    /// Keeps `schema` as a new version, and logs it. The version must be above
    /// every stored one.
    fn put_schema(&mut self, schema: &Schema, at_ms: u64) -> Result<()>;

    /// Keeps the record of a move, replacing the one with its id, and logs the step.
    fn put_move(&mut self, record: MoveRecord, at_ms: u64) -> Result<()>;

    /// Every move that was ever journaled, in the order they began.
    fn moves(&self) -> Result<Vec<MoveRecord>>;

    /// Adds lines to the audit log, in one write.
    fn append_audit(&mut self, entries: &[AuditEntry]) -> Result<()>;

    /// The whole audit log, oldest first.
    fn audit(&self) -> Result<Vec<AuditEntry>>;
}
