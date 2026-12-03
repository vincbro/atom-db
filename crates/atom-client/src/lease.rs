use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
mod fuzz;

/// What a push client does once its lease has run out and it has not heard from
/// the router.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// Stop serving: a lookup fails until the router has been heard from.
    Strict,
    /// Keep answering reads from the schema held, however old the lease is. A write
    /// still needs a running lease.
    Soft,
}

/// The moment a client's lease ends, in milliseconds on the client's own clock.
///
/// The router grants a lease with every schema and every renewal. A renewal is
/// counted from the moment the client sent it, which is never later than the router
/// counts it from. A schema the router pushes is counted from the moment it arrives,
/// which is later than the router counts it from by the time it took to travel, so
/// the router's `margin_ms` has to be at least that.
///
/// After every call the end is the highest one ever set, so a renewal that arrives
/// late never shortens a lease that a newer one has extended.
#[derive(Debug)]
pub struct Lease {
    end_ms: AtomicU64,
}

impl Lease {
    /// A lease that has not been granted yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            end_ms: AtomicU64::new(0),
        }
    }

    /// Grants `ttl_ms` from `from_ms`.
    pub fn grant(&self, from_ms: u64, ttl_ms: u32) {
        self.end_ms
            .fetch_max(from_ms + u64::from(ttl_ms), Ordering::Relaxed);
    }

    /// Whether the lease still runs at `now_ms`.
    #[must_use]
    pub fn runs_at(&self, now_ms: u64) -> bool {
        now_ms < self.end_ms.load(Ordering::Relaxed)
    }

    /// The moment the lease ends, or 0 before one was granted.
    #[must_use]
    pub fn end_ms(&self) -> u64 {
        self.end_ms.load(Ordering::Relaxed)
    }
}

impl Default for Lease {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_runs_until_its_end() {
        let lease = Lease::new();
        assert!(!lease.runs_at(0), "none is granted yet");
        lease.grant(100, 50);
        assert!(lease.runs_at(149), "the last millisecond");
        assert!(!lease.runs_at(150), "the end itself is over");
    }

    #[test]
    fn a_late_grant_does_not_shorten_the_lease() {
        let lease = Lease::new();
        lease.grant(200, 100);
        lease.grant(100, 50);
        assert_eq!(lease.end_ms(), 300);
    }
}
