use atom_core::{Schema, Version};

use super::{Error, Result, Store};
use crate::{
    audit::{AuditEntry, AuditEvent},
    journal::MoveRecord,
};

/// A store that keeps everything in memory, for tests and for runs that do not
/// need the router to survive a restart.
#[derive(Clone, Debug, Default)]
pub struct MemoryStore {
    schemas: Vec<Schema>,
    moves: Vec<MoveRecord>,
    audit: Vec<AuditEntry>,
}

impl MemoryStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Store for MemoryStore {
    fn latest_schema(&self) -> Result<Option<Schema>> {
        Ok(self.schemas.last().cloned())
    }

    fn latest_version(&self) -> Result<Option<Version>> {
        Ok(self.schemas.last().map(Schema::version))
    }

    fn put_schema(&mut self, schema: &Schema, at_ms: u64) -> Result<()> {
        if let Some(stored) = self.schemas.last()
            && stored.version() >= schema.version()
        {
            return Err(Error::NotNewer {
                stored: stored.version().0,
                got: schema.version().0,
            });
        }
        self.schemas.push(schema.clone());
        self.audit.push(AuditEntry {
            at_ms,
            event: AuditEvent::Version(schema.version()),
        });
        Ok(())
    }

    fn put_move(&mut self, record: MoveRecord, at_ms: u64) -> Result<()> {
        match self.moves.iter_mut().find(|held| held.id == record.id) {
            Some(held) => *held = record,
            None => self.moves.push(record),
        }
        self.audit.push(AuditEntry {
            at_ms,
            event: AuditEvent::Move {
                id: record.id,
                step: record.step,
            },
        });
        Ok(())
    }

    fn moves(&self) -> Result<Vec<MoveRecord>> {
        Ok(self.moves.clone())
    }

    fn append_audit(&mut self, entries: &[AuditEntry]) -> Result<()> {
        self.audit.extend_from_slice(entries);
        Ok(())
    }

    fn audit(&self) -> Result<Vec<AuditEntry>> {
        Ok(self.audit.clone())
    }
}
