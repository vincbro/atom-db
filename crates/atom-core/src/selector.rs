use crate::hash::RouteHash;

/// A stretch of the hash space, both ends included.
///
/// It is empty when `first` is above `last`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub first: RouteHash,
    pub last: RouteHash,
}

impl Range {
    #[must_use]
    pub fn contains(self, hash: RouteHash) -> bool {
        self.first <= hash && hash <= self.last
    }
}

/// The unit of a lock or a move: a hash range, or a single customer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selector {
    Range(Range),
    Customer(RouteHash),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_includes_both_ends() {
        let range = Range {
            first: RouteHash(10),
            last: RouteHash(20),
        };
        assert!(range.contains(RouteHash(10)), "first is inside");
        assert!(range.contains(RouteHash(20)), "last is inside");
        assert!(!range.contains(RouteHash(9)), "below first");
        assert!(!range.contains(RouteHash(21)), "above last");
    }

    #[test]
    fn range_with_first_above_last_is_empty() {
        let range = Range {
            first: RouteHash(20),
            last: RouteHash(10),
        };
        assert!(!range.contains(RouteHash(15)), "nothing is inside");
    }
}
