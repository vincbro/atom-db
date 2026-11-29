use std::sync::Arc;

use arc_swap::ArcSwap;
use atom_core::{DatabaseId, RouteHash, Schema, Version};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// The routing schema a client serves from, replaced by one atomic pointer swap.
///
/// A lookup reads the pointer once and answers from that schema alone, so it never
/// sees a new override next to an old route table, and never waits for an install.
///
/// After every call the installed version is the highest one ever accepted, so it
/// never goes down, and what a reader sees is one whole schema, never a mix of two.
#[derive(Debug)]
pub struct Routing {
    schema: ArcSwap<Schema>,
}

impl Routing {
    #[must_use]
    pub fn new(schema: Schema) -> Self {
        Self {
            schema: ArcSwap::from_pointee(schema),
        }
    }

    /// The database a customer with this hash lives on, in the installed schema.
    ///
    /// Hot path: it allocates nothing and takes no lock.
    #[must_use]
    pub fn lookup(&self, hash: RouteHash) -> DatabaseId {
        self.schema.load().lookup(hash)
    }

    #[must_use]
    pub fn version(&self) -> Version {
        self.schema.load().version()
    }

    /// The installed schema, for a caller that needs several answers from one version.
    #[must_use]
    pub fn snapshot(&self) -> Arc<Schema> {
        self.schema.load_full()
    }

    /// Installs `schema` if its version is strictly newer than the installed one,
    /// and returns the version now installed.
    ///
    /// Concurrent installs are safe: the newer-than check and the swap are one step,
    /// so a slow older schema never replaces a newer one.
    pub fn install(&self, schema: Schema) -> Result<Version> {
        let offered = schema.version();
        let installed = self.version();
        // a refusal here skips the allocation below, the rcu stays the authoritative check
        if installed >= offered {
            return Err(Error::NotNewer { installed, offered });
        }
        let schema = Arc::new(schema);
        let mut installed = offered;
        self.schema.rcu(|current| {
            installed = current.version();
            if installed < offered {
                Arc::clone(&schema)
            } else {
                Arc::clone(current)
            }
        });
        if installed >= offered {
            return Err(Error::NotNewer { installed, offered });
        }
        self.check_invariants(offered);
        Ok(offered)
    }

    /// Checks that the installed version never fell below the one just installed. Debug builds only.
    fn check_invariants(&self, installed: Version) {
        debug_assert!(
            self.version() >= installed,
            "an install never lowers the version"
        );
    }
}
