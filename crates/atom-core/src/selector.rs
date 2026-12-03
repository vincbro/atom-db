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

    /// The whole hash space.
    pub const ALL: Self = Self {
        first: RouteHash(0),
        last: RouteHash(u64::MAX),
    };

    /// Part `index`, counted from 0, of the hash space cut into `count` equal parts,
    /// the last one taking what is left over. `None` if there is no such part.
    #[must_use]
    pub fn equal_part(index: u64, count: u64) -> Option<Self> {
        if index >= count {
            return None;
        }
        let step = u64::MAX / count;
        let last = if index + 1 == count {
            u64::MAX
        } else {
            (index + 1) * step - 1
        };
        Some(Self {
            first: RouteHash(index * step),
            last: RouteHash(last),
        })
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
    fn equal_parts_cover_the_hash_space_with_no_gap_or_overlap() {
        for count in [1, 2, 3, 4, 7] {
            let parts: Vec<Range> = (0..count)
                .map(|index| Range::equal_part(index, count).expect("a part"))
                .collect();
            assert_eq!(parts[0].first, Range::ALL.first, "starts at the bottom");
            assert_eq!(
                parts[parts.len() - 1].last,
                Range::ALL.last,
                "ends at the top"
            );
            for pair in parts.windows(2) {
                assert_eq!(pair[1].first.0, pair[0].last.0 + 1, "they meet exactly");
            }
        }
        assert_eq!(Range::equal_part(2, 2), None, "there is no third half");
        assert_eq!(Range::equal_part(0, 0), None, "nor a part of none");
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
